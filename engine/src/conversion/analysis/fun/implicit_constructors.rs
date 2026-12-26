// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::vendored_bindgen::callbacks::{
    Explicitness, InstantiationKind, MethodKind as BindgenMethodKind, OwnObjectReference,
    SpecialMemberKind, Visibility as CppVisibility,
};
use indexmap::map::IndexMap as HashMap;
use indexmap::{map::Entry, set::IndexSet as HashSet};
use itertools::Itertools;

use syn::{PatType, Type};

use crate::conversion::analysis::type_converter::TypeKind;
use crate::conversion::std_kinds::StdKind;
use crate::conversion::type_helpers::{
    array_element_type, is_volatile_qualified, ptr_is_mut, strip_qualifier_markers,
    unwrap_reference,
};
use crate::{
    conversion::{
        analysis::{
            depth_first::fields_and_bases_first,
            pod::{describe_instantiation_bases, FieldInfo},
            tdef::{resolve_typedefs, typedef_targets},
        },
        api::{Api, ApiName, FuncToConvert},
        apivec::ApiVec,
        class_graph::{BaseEdge, BaseNaming, ClassGraph, HeldTwice},
        convert_error::{ConvertErrorWithContext, ErrorContext},
        ConvertErrorFromCpp,
    },
    known_types::{known_types, KnownTypeConstructorDetails},
    parse_callbacks::{MemberFunctionTemplate, ParseCallbackResults},
    types::{make_ident, QualifiedName},
};

mod specialization_members;

use specialization_members::{class_entries, template_declarations, ClassEntries, ClassEntry};

use super::{
    instantiated_template,
    overload_ambiguity::{ParamPassing, ReferenceKind},
    special_member_to_string, ArgumentAnalysis, FnAnalysis, FnKind, FnPrePhase1, MethodKind,
    TraitMethodKind,
};

/// Indicates what we found out about a category of special member function.
///
/// In the end, we only care whether it's public and exists, but we track a bit more information to
/// support determining the information for dependent classes.
#[derive(Debug, Copy, Clone)]
pub(super) enum SpecialMemberFound {
    /// This covers being deleted in any way:
    ///   * Explicitly deleted
    ///   * Implicitly defaulted when that means being deleted
    ///   * Explicitly defaulted when that means being deleted
    ///
    /// It also covers not being either user declared or implicitly defaulted.
    NotPresent,
    /// Implicit special member functions, indicated by this, are always public.
    Implicit,
    /// This covers being explicitly defaulted (when that is not deleted) or being user-defined.
    Explicit(CppVisibility),
    /// C++ has it, and calling it may be an error: it uses a definition which
    /// a template provides, and C++ instantiates one only when it is
    /// used ([temp.inst]/3). Nothing is claimed which calls it, and nothing
    /// which follows from its not being there.
    Unchecked,
}

impl SpecialMemberFound {
    /// Whether nobody may call it: for a destructor, which every class has,
    /// one C++ deleted.
    pub(super) const fn is_deleted(self) -> bool {
        matches!(self, Self::NotPresent)
    }

    /// Returns whether code outside of subclasses can call this special member function.
    pub const fn callable_any(self) -> bool {
        matches!(self, Self::Explicit(CppVisibility::Public) | Self::Implicit)
    }

    /// Returns whether code in a subclass can call this special member function.
    pub const fn callable_subclass(self) -> bool {
        matches!(
            self,
            Self::Explicit(CppVisibility::Public | CppVisibility::Protected) | Self::Implicit
        )
    }

    /// Returns whether this exists at all. Note that this will return true even if it's private,
    /// which is generally not very useful, but does come into play for some rules around which
    /// default special member functions are deleted vs don't exist.
    pub const fn exists(self) -> bool {
        matches!(self, Self::Explicit(_) | Self::Implicit)
    }

    pub const fn exists_implicit(self) -> bool {
        matches!(self, Self::Implicit)
    }

    pub const fn exists_explicit(self) -> bool {
        matches!(self, Self::Explicit(_))
    }
}

/// Why a class hasn't got one of the special member functions which autocxx
/// would otherwise have given Rust a way to call.
///
/// A type with no constructors at all is baffling to meet in the generated
/// docs, and every fact needed to explain it is right here in this analysis.
/// See <https://github.com/google/autocxx/issues/1034>.
#[derive(Debug, Clone)]
pub enum WhyNoSpecialMember {
    /// autocxx doesn't understand some of this class's own bases or fields
    /// well enough to run C++'s rules, so it declined to guess. Describes the
    /// ones it couldn't work out, where it knows which they were.
    DependenciesNotUnderstood(Vec<String>),
    /// The class was named in an `opaque!` directive, so bindgen replaced its
    /// innards with a blob of bytes and there are no members left to run
    /// C++'s rules over. Told apart from
    /// [`Self::DependenciesNotUnderstood`] because this is what the user
    /// asked for, and because the advice attached to that one - name the
    /// offending type in a `generate!` directive - is no help here.
    DeclaredOpaque,
    /// The class has a base which is a class template instantiation, so
    /// autocxx has neither its name nor its members to run C++'s rules over.
    /// Holds the C++ spelling of each such base it can spell.
    InstantiationBase(Vec<String>),
    /// A base class is an instantiation `instantiable!` names. That directive
    /// claims no such member for it. Holds the base, described.
    NotClaimedForInstantiationBase(String),
    /// A base class or a field has no version of the member which this class
    /// could have called.
    DependencyLacksIt {
        /// The base or field, described for a human: "base class `B`",
        /// "field `x` of type `Foo`".
        dependency: String,
        /// Which of *its* special member functions was missing. Not always
        /// the same one: a class with an undestroyable member has no default
        /// constructor either, because the constructor could never be undone.
        member: SpecialMemberKind,
    },
    /// The version of the member a base class or a field has is
    /// [`SpecialMemberFound::Unchecked`].
    DependencyUnchecked {
        /// As in [`Self::DependencyLacksIt`].
        dependency: String,
        /// Which of its special member functions that is.
        member: SpecialMemberKind,
    },
    /// The class has a field of reference type and no default member
    /// initializer to bind it, which deletes the default constructor C++
    /// would otherwise have declared implicitly. Only that one: a constructor
    /// the C++ source writes out can bind the reference in its member
    /// initializer list, and the copy and move constructors bind it to
    /// whatever the object they're copying from bound it to.
    ReferenceField { field: Option<String> },
    /// The class has a `const` field with no default member initializer,
    /// which deletes the default constructor C++ would otherwise have
    /// declared implicitly - unless the field's type gives itself a value
    /// ([`DefaultInitialization::GivesValue`]).
    /// Raised also where that could not be shown, which is the safe
    /// direction.
    ///
    /// A constructor the C++ source writes out can still initialize the field
    /// in its member initializer list.
    ///
    /// Only the default constructor is withdrawn here. A `const` field of
    /// *class* type can also delete the copy and move constructors, when the
    /// class has no copy constructor taking a const source - the const member
    /// cannot be moved from, and falls back to a copy which is not there. That
    /// rule runs where `fields_items_found` is built, and reports itself as
    /// [`Self::DependencyLacksIt`] naming the field, so it does not arrive
    /// here.
    ConstField { field: Option<String> },
    /// The class has a field of rvalue reference (`&&`) type.
    RvalueReferenceField,
    /// C++ withdraws a class's implicitly declared copy constructor once the
    /// class declares a move constructor.
    MoveConstructorDeclared,
    /// Likewise once the class declares a move assignment operator.
    MoveAssignmentDeclared,
    /// C++ declares no move constructor for a class declaring a copy
    /// assignment operator, and the copy constructor `std::move` would select
    /// instead is not there either.
    CopyAssignmentDeclared,
    /// C++ declares this class's copy constructor as `T(T&)` rather than
    /// `T(const T&)`, because the named base or field has no copy constructor
    /// which accepts a const source. autocxx has no way to offer that shape:
    /// `moveit`'s `CopyNew` copies from a `&self`, and this constructor wants
    /// a mutable lvalue.
    ImplicitCopyConstructorIsNonConst { dependency: String },
    /// cl.exe compiles the generated C++ and the class holds the named base
    /// both as a virtual base and as a base subobject of its own. cl's copy
    /// and move constructors, implicit or `= default`, initialize the virtual
    /// base from the source converted to it, which the second subobject makes
    /// ambiguous (C2594).
    VirtualBaseHeldTwiceOnMsvc { base: String },
    /// As [`Self::VirtualBaseHeldTwiceOnMsvc`], where the class may hold the
    /// base so. `unseen` is the clause naming the class whose bases are not
    /// all seen, behind which the second subobject or the virtual base may be.
    VirtualBaseMayBeHeldTwiceOnMsvc { base: String, unseen: String },
}

impl WhyNoSpecialMember {
    /// What the member is, this being why it is not offered.
    const fn found(&self) -> SpecialMemberFound {
        match self {
            Self::DependencyUnchecked { .. } => SpecialMemberFound::Unchecked,
            _ => SpecialMemberFound::NotPresent,
        }
    }

    /// The note to leave in the generated documentation for a type which
    /// hasn't got `member`.
    pub(crate) fn describe(&self, member: SpecialMemberKind) -> String {
        let member = special_member_to_string(member);
        match self {
            Self::DependenciesNotUnderstood(names) if names.is_empty() => format!(
                "autocxx has not given this type a {member}: it could not work out all of this \
                 class's members, and so cannot tell which special member functions C++ declares \
                 for it. Any constructor which the C++ source declares explicitly is still \
                 available."
            ),
            Self::DependenciesNotUnderstood(names) => format!(
                "autocxx has not given this type a {member}: it does not understand {}, which \
                 this class has as a base or a field, and so cannot tell which special member \
                 functions C++ declares for it. Naming the offending type in a `generate!` \
                 directive may be enough to work it out. Any constructor which the C++ source \
                 declares explicitly is still available.",
                names.iter().join(", ")
            ),
            Self::DeclaredOpaque => format!(
                "autocxx has not given this type a {member}: it was declared opaque, so its \
                 members are not visible here and C++'s rules for which special member functions \
                 it declares cannot be run. Any constructor which the C++ source declares \
                 explicitly is still available."
            ),
            Self::InstantiationBase(spelled) => format!(
                "autocxx has not given this type a {member}: it cannot tell whether C++ provides \
                 one, because it does not understand {}. Write the constructor out in the C++ \
                 source, not as `= default`, or make one through a C++ factory function.",
                describe_instantiation_bases(spelled)
            ),
            Self::NotClaimedForInstantiationBase(dependency) => format!(
                "autocxx has not given this type a {member}: its {dependency} is a class template \
                 instantiation which an `instantiable!` directive names. That directive \
                 vouches only for a default constructor and a destructor."
            ),
            Self::DependencyLacksIt {
                dependency,
                member: dependency_member,
            } => format!(
                "C++ gives this type no {member}, because its {dependency} has no accessible {}.",
                special_member_to_string(*dependency_member)
            ),
            Self::DependencyUnchecked {
                dependency,
                member: dependency_member,
            } => format!(
                "autocxx has not given this type a {member}: it uses the {} of its {dependency}, \
                 which comes from a template. C++ compiles the definition only when something \
                 uses it, so nothing here shows that it compiles. Write the {member} out in the \
                 C++ source, not as `= default`, or make one through a C++ factory function.",
                special_member_to_string(*dependency_member)
            ),
            Self::ReferenceField { field: Some(field) } => format!(
                "C++ gives this type no {member}, because its field `{field}` is a reference with \
                 no default member initializer, leaving an implicitly declared constructor \
                 nothing to bind it to. A constructor written out in the C++ source can bind it \
                 in its member initializer list."
            ),
            Self::ReferenceField { field: None } => format!(
                "C++ gives this type no {member}, because it has a reference field with no \
                 default member initializer, leaving an implicitly declared constructor nothing \
                 to bind it to. A constructor written out in the C++ source can bind it in its \
                 member initializer list."
            ),
            Self::ConstField { field: Some(field) } => format!(
                "autocxx has not given this type a {member}, because its field `{field}` is \
                 `const`, has no default member initializer, and so an implicitly declared \
                 constructor would have no way to give it its one and only value. C++ still \
                 declares one where default-initializing the field's type gives it a value: \
                 where the type has a default constructor the C++ source provides, or where \
                 each of its members is given a value in turn. autocxx could show neither for \
                 this field. A type with nothing to give a value to is not counted, because \
                 compilers differ on it. A constructor written out in the C++ source can initialize the \
                 field in its member initializer list."
            ),
            Self::ConstField { field: None } => format!(
                "autocxx has not given this type a {member}, because it has a `const` field with \
                 no default member initializer, and so an implicitly declared constructor would \
                 have no way to give it its one and only value. C++ still declares one where \
                 default-initializing the field's type gives it a value: where the type has a \
                 default constructor the C++ source provides, or where each of its members is \
                 given a value in turn. autocxx could show neither for this field. A type with \
                 nothing to give a value to is not counted, because compilers differ on it. A \
                 constructor written out in the C++ source can initialize the field in its member \
                 initializer list."
            ),
            Self::RvalueReferenceField => format!(
                "C++ gives this type no {member}, because it has a field of rvalue reference \
                 (`&&`) type."
            ),
            Self::MoveConstructorDeclared => format!(
                "C++ gives this type no {member}, because it declares a move constructor, which \
                 withdraws the copy constructor C++ would otherwise have declared implicitly."
            ),
            Self::MoveAssignmentDeclared => format!(
                "C++ gives this type no {member}, because it declares a move assignment \
                 operator, which withdraws the copy constructor C++ would otherwise have declared \
                 implicitly."
            ),
            Self::CopyAssignmentDeclared => format!(
                "C++ gives this type no {member}, because it declares a copy assignment \
                 operator, which withdraws the move constructor C++ would otherwise have \
                 declared implicitly, and it has no copy constructor for a move to use instead."
            ),
            Self::ImplicitCopyConstructorIsNonConst { dependency } => format!(
                "autocxx has not given this type a {member}. C++ declares one, but as \
                 `T(T&)` rather than `T(const T&)`, because its {dependency} has no copy \
                 constructor accepting a const source - and a constructor which copies from a \
                 mutable lvalue is not something autocxx can synthesize or expose as CopyNew. \
                 A copy constructor written out in the C++ source is still available."
            ),
            Self::VirtualBaseHeldTwiceOnMsvc { base } => format!(
                "autocxx has not given this type a {member}, because the class holds `{base}` \
                 both as a virtual base and as a base subobject of its own, and the MSVC \
                 compiler rejects the {member} it writes for such a class: it converts the \
                 source to `{base}`, which is ambiguous (error C2594). Clang and GCC accept it, \
                 so this applies only where the target is MSVC. A {member} written out in the \
                 C++ source, not as `= default`, is still available."
            ),
            Self::VirtualBaseMayBeHeldTwiceOnMsvc { base, unseen } => format!(
                "autocxx has not given this type a {member}, because the class may hold `{base}` \
                 both as a virtual base and as a base subobject of its own: {unseen}, so \
                 autocxx cannot tell. The MSVC compiler rejects the {member} it writes for such \
                 a class: it converts the source to `{base}`, which is ambiguous (error C2594). \
                 Clang and GCC accept it, so this applies only where the target is MSVC. A \
                 {member} written out in the C++ source, not as `= default`, is still available."
            ),
        }
    }
}

/// Why each of the constructors autocxx would have offered is missing, where
/// we both know and think it worth saying. See [`WhyNoSpecialMember`].
///
/// Deliberately silent about the everyday case of a class which declares
/// constructors of its own, and so gets no implicit ones: those classes have
/// visible constructors already, and a note on each of them would be noise.
#[derive(Debug, Clone, Default)]
pub struct WhyNoConstructors {
    pub(crate) default_constructor: Option<WhyNoSpecialMember>,
    pub(crate) copy_constructor: Option<WhyNoSpecialMember>,
    pub(crate) move_constructor: Option<WhyNoSpecialMember>,
}

/// Describes a base class for [`WhyNoSpecialMember::DependencyLacksIt`].
fn describe_base(base: &QualifiedName) -> String {
    format!("base class `{}`", base.to_cpp_name())
}

/// Describes a field for [`WhyNoSpecialMember::DependencyLacksIt`], with
/// whatever of its name and type we happen to know.
///
/// Says when the field is `const` or `volatile`, because the answers recorded
/// against a qualified field are about the field and not about its type - see
/// where `fields_items_found` is built - and a reader who went and looked the
/// type up would find it can do the thing we said was missing.
fn describe_field(field: &FieldInfo, ty: Option<&QualifiedName>) -> String {
    let qualifier = match (field.is_const, field.is_volatile) {
        (true, true) => "`const volatile` ",
        (true, false) => "`const` ",
        (false, true) => "`volatile` ",
        (false, false) => "",
    };
    match (&field.name, ty) {
        (Some(name), Some(ty)) => {
            format!("{qualifier}field `{name}` of type `{}`", ty.to_cpp_name())
        }
        (Some(name), None) => format!("{qualifier}field `{name}`"),
        (None, Some(ty)) => format!("{qualifier}field of type `{}`", ty.to_cpp_name()),
        (None, None) => format!("a {qualifier}field"),
    }
}

/// The first type argument of the last segment of `typ`.
/// The `std::vector` `path` names: itself, or the vector a concrete type
/// autocxx made for one stands for, as it does for a vector of pointers.
fn vector_path<'a>(
    path: &'a syn::TypePath,
    vector_definitions: &'a HashMap<QualifiedName, syn::TypePath>,
) -> Option<&'a syn::TypePath> {
    let name = QualifiedName::from_type_path(path);
    if StdKind::of_cpp_name(&name) == Some(StdKind::Vector) {
        Some(path)
    } else {
        vector_definitions.get(&name)
    }
}

/// Whether C++ copies a `std::vector` element of type `element`: a pointer
/// always, a vector where its own element is copied, and any other type where
/// its copy constructor is callable.
fn vector_element_is_copyable(
    element: &Type,
    vector_definitions: &HashMap<QualifiedName, syn::TypePath>,
    get_items_found: &dyn Fn(&QualifiedName) -> Option<ItemsFound>,
) -> bool {
    match element {
        Type::Ptr(_) => true,
        Type::Path(path) => match vector_path(path, vector_definitions) {
            Some(vector) => first_type_argument(vector).is_some_and(|inner| {
                vector_element_is_copyable(inner, vector_definitions, get_items_found)
            }),
            None => get_items_found(&QualifiedName::from_type_path(path))
                .is_some_and(|found| found.const_copy_constructor.callable_any()),
        },
        _ => false,
    }
}

fn first_type_argument(typ: &syn::TypePath) -> Option<&Type> {
    match &typ.path.segments.last()?.arguments {
        syn::PathArguments::AngleBracketed(args) => args.args.iter().find_map(|arg| match arg {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        }),
        _ => None,
    }
}

/// Describes the bases and fields whose own special member functions autocxx
/// couldn't work out. Those are what stop it running C++'s rules for the class
/// which has them, and so what the user would have to name in a `generate!`
/// directive to get constructors for that class.
fn unknown_dependencies(
    bases: &[BaseEdge],
    field_info: &[FieldInfo],
    get_items_found: impl Fn(&QualifiedName) -> Option<ItemsFound>,
    field_type_name: impl Fn(&FieldInfo) -> Option<QualifiedName>,
) -> Vec<String> {
    let name_of = |qn: &QualifiedName| format!("`{}`", qn.to_cpp_name());
    bases
        .iter()
        .filter(|base| get_items_found(base.name(BaseNaming::Resolved)).is_none())
        .map(|base| name_of(base.name(BaseNaming::Reported)))
        .chain(field_info.iter().filter_map(|field| match field.type_kind {
            TypeKind::Regular | TypeKind::SubclassHolder(_) => match field_type_name(field) {
                // A field whose type we can't even name is still a field we
                // don't understand, so say what we can about it.
                None => Some(describe_field(field, None)),
                Some(ty) if get_items_found(&ty).is_none() => Some(name_of(&ty)),
                Some(_) => None,
            },
            // Pointer and reference fields are always understood; see the
            // arms which handle them in `find_constructors_present`.
            _ => None,
        }))
        .collect()
}

/// Runs the requirements one of C++'s "the implicitly declared X is deleted
/// if..." rules places on a class's bases or fields, and reports the first
/// base or field which fails one, along with which requirement it failed.
fn first_dependency_lacking<const N: usize>(
    dependencies: &[(String, ItemsFound)],
    requirements: impl Fn(&ItemsFound) -> [(SpecialMemberKind, bool); N],
) -> Option<WhyNoSpecialMember> {
    dependencies.iter().find_map(|(dependency, items_found)| {
        requirements(items_found)
            .into_iter()
            .find(|(_, met)| !met)
            .map(|(member, _)| {
                let dependency = dependency.clone();
                if items_found.is_unchecked(member) {
                    WhyNoSpecialMember::DependencyUnchecked { dependency, member }
                } else {
                    WhyNoSpecialMember::DependencyLacksIt { dependency, member }
                }
            })
    })
}

/// The first of a class's bases or fields which `caller` cannot copy from a
/// `const` lvalue.
fn lacks_const_copy(
    dependencies: &[(String, ItemsFound)],
    caller: Caller,
) -> Option<WhyNoSpecialMember> {
    first_dependency_lacking(dependencies, |items_found| {
        [(
            SpecialMemberKind::CopyConstructor,
            caller.may_call(items_found.const_copy_constructor),
        )]
    })
}

impl ItemsFound {
    /// Whether calling this constructor may be an error although it is there.
    const fn is_unchecked(&self, member: SpecialMemberKind) -> bool {
        const fn unchecked(found: SpecialMemberFound) -> bool {
            matches!(found, SpecialMemberFound::Unchecked)
        }
        match member {
            SpecialMemberKind::DefaultConstructor => unchecked(self.default_constructor),
            SpecialMemberKind::CopyConstructor => {
                unchecked(self.const_copy_constructor) || unchecked(self.non_const_copy_constructor)
            }
            SpecialMemberKind::MoveConstructor => {
                unchecked(self.move_constructor) || unchecked(self.const_copy_constructor)
            }
            SpecialMemberKind::Destructor | SpecialMemberKind::AssignmentOperator => false,
        }
    }

    /// Whether the constructor which moves one is one the class declares:
    /// its move constructor, or the copy constructor standing in for one.
    pub(super) const fn moves_by_a_declared_constructor(&self) -> bool {
        matches!(self.move_constructor, SpecialMemberFound::Explicit(_))
            || (!self.move_constructor.exists()
                && matches!(self.const_copy_constructor, SpecialMemberFound::Explicit(_)))
    }
}

/// Whether `template` is `std::atomic`, no specialization of which C++
/// copies or moves and every one of which has a default constructor. Other
/// kinds C++ never copies or moves, the streams, have none.
fn is_never_copied_or_moved(template: &str) -> bool {
    StdKind::of(&QualifiedName::new_from_cpp_name(template)) == Some(StdKind::Atomic)
}

/// The known type `rust::Str` is, where `field` holds one or an array of them.
/// C++ holds it by value, `Str` being a pointer and a length; Rust spells it
/// `&str`, which the type converter labels a reference.
fn rust_str_member(field: &FieldInfo) -> Option<QualifiedName> {
    let Type::Reference(reference) = array_element_type(&field.ty) else {
        return None;
    };
    let Type::Path(path) = reference.elem.as_ref() else {
        return None;
    };
    let name = QualifiedName::from_type_path(path);
    known_types()
        .should_dereference_in_cpp(&name)
        .then_some(name)
}

/// Whether `field` holds an object by value, or an array of them, rather than
/// a pointer or a C++ reference.
fn holds_a_value(field: &FieldInfo) -> bool {
    matches!(
        field.type_kind,
        TypeKind::Regular | TypeKind::SubclassHolder(_)
    ) || rust_str_member(field).is_some()
}

/// What a member of a [`is_never_copied_or_moved`] template has. Its
/// destructor is not claimed trivial, which only costs a destructor call.
fn never_copied_or_moved_items_found(name: &ApiName) -> ItemsFound {
    ItemsFound {
        constructors_inheritable_from: Vec::new(),
        default_constructor: SpecialMemberFound::Implicit,
        destructor: SpecialMemberFound::Implicit,
        const_copy_constructor: SpecialMemberFound::NotPresent,
        non_const_copy_constructor: SpecialMemberFound::NotPresent,
        move_constructor: SpecialMemberFound::NotPresent,
        const_move_constructor: None,
        const_rvalue_construction: ConstRvalueConstruction::PicksUncallable,
        move_constructible: false,
        move_constructible_in_subclass: false,
        moves_or_destroys_deprecated: false,
        destructor_is_trivial: false,
        default_initialization: DefaultInitialization::LeavesUnset,
        name: Some(name.clone()),
        why_no_constructors: WhyNoConstructors::default(),
    }
}

/// What default-initializing an object of a class does to its value, which
/// decides whether a `const` member of the class needs an initializer of its
/// own ([class.default.ctor]/2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DefaultInitialization {
    /// Some of it is left without a value, or nothing shows otherwise. Taking
    /// this for the answer costs a default constructor C++ declares and never
    /// claims one it deletes.
    LeavesUnset,
    /// The class holds nothing which takes a value. C++ calls it
    /// const-default-constructible ([dcl.init.general]/7), but compilers
    /// differ on a `const` member of it, so such a member is not relied on.
    HasNothingToSet,
    /// It calls a default constructor the class provides, or sets a virtual
    /// table pointer or the value of some member or base and leaves none
    /// unset. Every compiler takes a `const` member of the class.
    GivesValue,
}

impl DefaultInitialization {
    /// That of a class whose members and bases have `parts`.
    fn of_parts(parts: impl Iterator<Item = Self>) -> Self {
        parts.fold(Self::HasNothingToSet, |whole, part| match (whole, part) {
            (Self::LeavesUnset, _) | (_, Self::LeavesUnset) => Self::LeavesUnset,
            (Self::GivesValue, _) | (_, Self::GivesValue) => Self::GivesValue,
            (Self::HasNothingToSet, Self::HasNothingToSet) => Self::HasNothingToSet,
        })
    }

    const fn gives_value_if(gives_value: bool) -> Self {
        if gives_value {
            Self::GivesValue
        } else {
            Self::LeavesUnset
        }
    }
}

/// Information about which special member functions exist based on the C++ rules.
///
/// Not all of this information is used directly, but we need to track it to determine the
/// information we do need for classes which are used as members or base classes.
#[derive(Debug, Clone)]
pub(super) struct ItemsFound {
    pub(super) default_constructor: SpecialMemberFound,
    pub(super) destructor: SpecialMemberFound,
    pub(super) const_copy_constructor: SpecialMemberFound,
    /// Remember that [`const_copy_constructor`] may be used in place of this if it exists.
    pub(super) non_const_copy_constructor: SpecialMemberFound,
    pub(super) move_constructor: SpecialMemberFound,
    /// Whether the class *declared* a `T(const T&&)`, and if so whether it
    /// can be called. C++ counts both spellings of a move constructor, and
    /// only this one can be handed the const xvalue a `const` member of this
    /// type produces, so a `const` field asks for it by name.
    ///
    /// Declaration matters as well as availability, because overload
    /// resolution stops at whichever constructor it selects: a declared
    /// `T(const T&&) = delete` is chosen for a const xvalue and then refused,
    /// and C++ does not go on to the copy constructor.
    ///
    /// `None` where the class declared none, which is also what the stand-ins
    /// say: C++ declares no `T(const T&&)` of its own accord.
    pub(super) const_move_constructor: Option<SpecialMemberFound>,

    /// What C++ makes of constructing one from a `const` rvalue of its type,
    /// as the wrapper of a function returning it `const` by value does.
    pub(super) const_rvalue_construction: ConstRvalueConstruction,

    /// Whether anyone may certainly construct one from an rvalue of its own
    /// type, as `std::is_move_constructible` asks. See
    /// [`is_move_constructible`].
    pub(super) move_constructible: bool,

    /// As [`Self::move_constructible`], asked by a class deriving from this
    /// one, which may call its protected constructors: whether the
    /// deriving class's defaulted move constructor can move this base.
    pub(super) move_constructible_in_subclass: bool,

    /// Whether the destructor, or the member which moves one - the move
    /// constructor, or the copy constructor standing in for it - is declared
    /// `[[deprecated]]`, so that C++ calling it outside the class warns.
    pub(super) moves_or_destroys_deprecated: bool,

    /// Whether C++ calls this class's destructor *trivial*: the class declares
    /// none of its own, and every base and field is itself trivially
    /// destructible. Destroying one of these does nothing whatsoever, which
    /// makes calling the destructor optional rather than merely cheap.
    ///
    /// Conservative in both the ways it can be: a `~T() = default;` counts as
    /// declaring one, and a class with a base or field we didn't understand
    /// counts as non-trivial, so this is never `true` where the truth is
    /// unknown.
    pub(super) destructor_is_trivial: bool,

    /// What default-initializing an object of the class does to its value.
    pub(super) default_initialization: DefaultInitialization,

    /// The full name of the type. We identify instances by [`QualifiedName`], because that's
    /// the only thing which [`FnKind::Method`] has to tie it to, and that's unique enough for
    /// identification.  However, when generating functions for implicit special members, we need
    /// the extra information here.
    ///
    /// Will always be `Some` if any of the other fields are [`SpecialMemberFound::Implict`],
    /// otherwise optional.
    pub(super) name: Option<ApiName>,

    /// Why the constructors above came out [`SpecialMemberFound::NotPresent`],
    /// where we can usefully say. Used only to document the absence to whoever
    /// reads the generated bindings.
    pub(super) why_no_constructors: WhyNoConstructors,

    /// The bases whose constructors `using Base::Base;` may make this class's
    /// own. C++ initializes the rest of the class as its defaulted default
    /// constructor would, so that has to be possible with the base left out,
    /// and the base has to be destructible. Empty where the class's bases and
    /// fields are not all understood.
    pub(super) constructors_inheritable_from: Vec<QualifiedName>,
}

impl ItemsFound {
    /// Returns whether we should generate a default constructor wrapper, because bindgen won't do
    /// one for the implicit default constructor which exists.
    pub(super) const fn implicit_default_constructor_needed(&self) -> bool {
        self.default_constructor.exists_implicit()
    }

    /// Returns whether we should generate a wrapper for an implicitly declared
    /// `T(const T&)`, because bindgen won't do one.
    pub(super) const fn implicit_const_copy_constructor_needed(&self) -> bool {
        self.const_copy_constructor.exists_implicit() && self.no_explicit_copy_constructor()
    }

    /// Whether the class declares a copy constructor of its own, of either
    /// shape, in which case bindgen has already given us a function for it.
    const fn no_explicit_copy_constructor(&self) -> bool {
        !(self.const_copy_constructor.exists_explicit()
            || self.non_const_copy_constructor.exists_explicit())
    }

    /// Returns whether we should generate a move constructor wrapper, because bindgen won't do one
    /// for the implicit move constructor which exists.
    pub(super) const fn implicit_move_constructor_needed(&self) -> bool {
        self.move_constructor.exists_implicit()
    }

    /// Returns whether we should generate a destructor wrapper, because bindgen won't do one for
    /// the implicit destructor which exists.
    pub(super) const fn implicit_destructor_needed(&self) -> bool {
        self.destructor.exists_implicit()
    }
}
#[derive(Clone, Copy, Hash, Eq, PartialEq, Debug)]
enum ExplicitKind {
    DefaultConstructor,
    ConstCopyConstructor,
    NonConstCopyConstructor,
    MoveConstructor,
    OtherConstructor,
    Destructor,
    ConstCopyAssignmentOperator,
    NonConstCopyAssignmentOperator,
    MoveAssignmentOperator,
}

/// Denotes a specific kind of explicit member function that we found.
#[derive(Hash, Eq, PartialEq)]
struct ExplicitType {
    ty: QualifiedName,
    kind: ExplicitKind,
}

/// Includes information about an explicit special member function which was found.
#[derive(Copy, Clone, Debug)]
enum ExplicitFound {
    UserDefined(CppVisibility),
    /// Explicitly defaulted, i.e. `= default`. The user asked for exactly what
    /// C++ would have written implicitly, so whether the member actually
    /// exists is decided by the same rules - it may well be deleted, which is
    /// what made this worth telling apart from `UserDefined`. See
    /// <https://github.com/google/autocxx/issues/815>.
    Defaulted(CppVisibility),
    /// One a class template provides, as an instantiation has it. C++
    /// instantiates its body only when something calls it ([temp.inst]/3), so
    /// it takes part in overload resolution and calling it may be an error:
    /// `W(const W& o) : t(o.t) {}` is there whatever `T` is.
    /// Nothing is claimed which calls it.
    InstantiatedOnUse(CppVisibility),
    /// Note that this always means explicitly deleted, because this enum only represents
    /// explicit declarations.
    Deleted,
    /// Indicates that we found more than one explicit of this kind. This is possible with most of
    /// them, and we just bail and mostly act as if they're deleted. We'd have to decide whether
    /// they're ambiguous to use them, which is really complicated.
    Multiple,
}

/// Whether this was declared `= default`.
const fn is_defaulted(explicit: Option<&ExplicitFound>) -> bool {
    matches!(explicit, Some(ExplicitFound::Defaulted(_)))
}

/// What to report once the implicit rules have said the member survives.
/// A `= default`ed one is a real declaration which bindgen has already given
/// us a function for, and which may not be public; an absent one is implicit
/// and always public.
const fn found_as_declared(explicit: Option<&ExplicitFound>) -> SpecialMemberFound {
    match explicit {
        Some(ExplicitFound::Defaulted(visibility)) => SpecialMemberFound::Explicit(*visibility),
        _ => SpecialMemberFound::Implicit,
    }
}

/// What to report for one of a pair of members - the const and non-const copy
/// constructors - where the user wrote `= default` on at least one of them,
/// and so said which of the two the class has.
const fn found_only_if_defaulted(explicit: Option<&ExplicitFound>) -> SpecialMemberFound {
    match explicit {
        Some(ExplicitFound::Defaulted(visibility)) => SpecialMemberFound::Explicit(*visibility),
        _ => SpecialMemberFound::NotPresent,
    }
}

/// What a declared `T(const T&&)` is to a `const` member of the class.
///
/// `= default` defines it as deleted, its parameter not being the one C++
/// would have declared ([dcl.fct.def.default]/2). Two declarations,
/// `T(const T&&)` and `T(const volatile T&&)`, are not told apart here, so
/// neither is taken to be callable.
const fn const_move_found(found: ExplicitFound) -> SpecialMemberFound {
    match found {
        ExplicitFound::UserDefined(visibility) => SpecialMemberFound::Explicit(visibility),
        ExplicitFound::InstantiatedOnUse(_) => SpecialMemberFound::Unchecked,
        ExplicitFound::Deleted | ExplicitFound::Defaulted(_) | ExplicitFound::Multiple => {
            SpecialMemberFound::NotPresent
        }
    }
}

/// What to report when the implicit rules don't apply to this member at all,
/// so only a user-written definition would give it to us.
const fn found_if_user_defined(explicit: Option<&ExplicitFound>) -> SpecialMemberFound {
    match explicit {
        Some(ExplicitFound::UserDefined(visibility)) => SpecialMemberFound::Explicit(*visibility),
        Some(ExplicitFound::InstantiatedOnUse(_)) => SpecialMemberFound::Unchecked,
        _ => SpecialMemberFound::NotPresent,
    }
}

/// What C++ makes of `T(t)` outside the class, where `t` is a `const` rvalue
/// of `T`, at C++14: a function returning `const T` hands its wrapper one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConstRvalueConstruction {
    /// Some constructor may take it, or too little is known to say.
    MayCompile,
    /// Overload resolution picks a declared `T(const T&&)` or `T(const T&)`,
    /// deleted or not public, which no other non-template constructor
    /// outranks.
    PicksUncallable,
    /// No copy or move constructor takes it and the class has no base and no
    /// other constructor taking arguments. No conversion function helps: C++
    /// never uses one to convert an object to its own type.
    FindsNone,
}

/// What [`const_rvalue_construction`] decides from.
struct ConstRvalueFacts {
    declared: ConstRvalueConstructors,
    /// Whether the class declares `T(T&)`, `T(volatile T&)` or `T(const
    /// volatile T&)`, any of which keeps C++ from declaring `T(const T&)`.
    declares_another_copy: bool,
    /// Whether it declares a move constructor or move assignment operator,
    /// either of which makes an implicit copy constructor deleted.
    declares_a_move: bool,
    /// Whether it has no base and declares no constructor taking arguments
    /// beyond its copy and move constructors.
    takes_nothing_else: bool,
    /// The implicit rules' `T(const T&)`, or `None` where they could not be
    /// run.
    implicit_copy: Option<SpecialMemberFound>,
}

fn const_rvalue_construction(facts: &ConstRvalueFacts) -> ConstRvalueConstruction {
    use ConstRvalueConstruction::{FindsNone, MayCompile, PicksUncallable};
    const fn uncallable(found: ExplicitFound) -> bool {
        matches!(
            found,
            ExplicitFound::Deleted
                | ExplicitFound::UserDefined(CppVisibility::Private | CppVisibility::Protected)
                | ExplicitFound::Defaulted(CppVisibility::Private | CppVisibility::Protected)
        )
    }
    let picks = |found: ExplicitFound| {
        if uncallable(found) {
            PicksUncallable
        } else {
            MayCompile
        }
    };
    let otherwise = if facts.takes_nothing_else {
        FindsNone
    } else {
        MayCompile
    };
    // An rvalue reference outranks an lvalue reference, so a declared
    // `T(const T&&)` is chosen before `T(const T&)`.
    if let Some(moves) = facts.declared.moves {
        return picks(moves);
    }
    match (facts.declared.copy, facts.implicit_copy) {
        (Some(ExplicitFound::Multiple), _) | (_, Some(SpecialMemberFound::Unchecked)) => MayCompile,
        // A public `= default` is deleted or not as the implicit one would be.
        (Some(ExplicitFound::Defaulted(CppVisibility::Public)), Some(copy)) => {
            if copy.callable_any() {
                MayCompile
            } else {
                PicksUncallable
            }
        }
        (Some(ExplicitFound::Defaulted(CppVisibility::Public)), None) => MayCompile,
        (Some(copy), _) => picks(copy),
        (None, _) if facts.declares_another_copy => otherwise,
        // The implicit copy constructor is deleted or absent. Deleted, it may
        // still be `T(T&)` as its subobjects decide, which binds no `const`
        // object and leaves other constructors to C++.
        (None, _) if facts.declares_a_move => otherwise,
        (None, Some(copy)) if !copy.callable_any() => otherwise,
        (None, _) => MayCompile,
    }
}

/// Where a constructor is called from: outside the class, or from a class
/// deriving from it, which may also call its protected members.
#[derive(Clone, Copy)]
enum Caller {
    Outside,
    Subclass,
}

impl Caller {
    const fn may_call(self, found: SpecialMemberFound) -> bool {
        match self {
            Self::Outside => found.callable_any(),
            Self::Subclass => found.callable_subclass(),
        }
    }
}

/// Whether `T(std::move(t))` certainly compiles where `caller` is.
///
/// By a move constructor the caller may call. Otherwise a `T(const T&)` binds
/// the rvalue, but only where the class declares no move constructor in any
/// form, since a declared one is selected and whether a `= default`ed one is
/// deleted is not known for certain; and only where `copy_serves` says the
/// copy constructor is certain to be there for the caller.
/// One which is there and may not compile is selected too.
const fn is_move_constructible(
    caller: Caller,
    move_constructor: SpecialMemberFound,
    move_declared: bool,
    copy_serves: bool,
) -> bool {
    match move_constructor {
        SpecialMemberFound::Unchecked => false,
        _ => caller.may_call(move_constructor) || (!move_declared && copy_serves),
    }
}

/// The class whose declarations are those of `ty`: the template of a
/// specialization in `declared_as`, and any other class itself.
fn declarations_of<'t>(
    declared_as: &'t HashMap<QualifiedName, &QualifiedName>,
    ty: &'t QualifiedName,
) -> &'t QualifiedName {
    declared_as.get(ty).copied().unwrap_or(ty)
}

/// Analyzes which constructors are present for each type.
///
/// If a type has explicit constructors, bindgen will generate corresponding
/// constructor functions, which we'll have already converted to `make_unique` methods.
/// For types with implicit constructors, we enumerate them here.
///
/// It is tempting to make this a separate analysis phase, to be run later than
/// the function analysis; but that would make the code much more complex as it
/// would need to output a `FnAnalysisBody`. By running it as part of this phase
/// we can simply generate the sort of thing bindgen generates, then ask
/// the existing code in this phase to figure out what to do with it.
///
/// `virtual_bases_held_twice` gives, for each class whose copy and move
/// constructors cl.exe rejects unless written out, the base which costs them:
/// see [`WhyNoSpecialMember::VirtualBaseHeldTwiceOnMsvc`]. Empty for any other
/// compiler.
pub(super) fn find_constructors_present(
    apis: &ApiVec<FnPrePhase1>,
    parse_callback_results: &ParseCallbackResults,
    instantiable_concrete_types: &HashSet<QualifiedName>,
    virtual_bases_held_twice: &HashMap<QualifiedName, HeldTwice>,
) -> HashMap<QualifiedName, ItemsFound> {
    let enums: HashSet<QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Enum { name, .. } => Some(name.name.clone()),
            _ => None,
        })
        .collect();
    let vector_definitions: HashMap<QualifiedName, syn::TypePath> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition: Some(definition),
                ..
            } => match &definition.0 {
                Type::Path(path)
                    if StdKind::of_cpp_name(&QualifiedName::from_type_path(path))
                        == Some(StdKind::Vector) =>
                {
                    Some((name.name.clone(), path.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    let graph = ClassGraph::of(apis);
    let ClassEntries {
        entries,
        specialization_bases,
        templates,
    } = class_entries(apis, &graph, parse_callback_results);
    // The templates of `instantiable!` types too, each once however many
    // instantiate it.
    let templates: Vec<QualifiedName> = templates
        .into_iter()
        .chain(apis.iter().filter_map(|api| match api {
            Api::ConcreteType {
                name,
                rs_definition,
                cpp_definition,
                ..
            } if instantiable_concrete_types.contains(&name.name) => {
                instantiated_template(rs_definition.as_deref(), cpp_definition)
            }
            _ => None,
        }))
        .unique()
        .collect();
    let ExplicitItems {
        explicits,
        const_volatile_copy_constructors,
        copy_slot_takes_volatile,
        const_rvalue_constructors,
        defaults_taking_arguments,
        default_constructor_templates,
        own_object_templates,
        move_slot_takes_const,
        deprecated,
    } = find_explicit_items(apis, &templates, parse_callback_results);
    // A specialization's declarations are its template's, and a member's type
    // names the specialization.
    let declared_as: HashMap<QualifiedName, &QualifiedName> = entries
        .iter()
        .filter(|entry| entry.specialization)
        .map(|entry| (entry.name.name.clone(), &entry.declarations))
        .collect();
    // What the rules found for the specializations, which only the classes
    // holding or deriving from one read: none is a type autocxx binds.
    let mut specializations_found: HashMap<QualifiedName, ItemsFound> = HashMap::new();

    // These contain all the classes we've seen so far with the relevant properties on their
    // constructors of each kind. We iterate via [`depth_first`], so analyzing later classes
    // just needs to check these.
    //
    // Important only to ask for a depth-first analysis of structs, because
    // when all APIs are considered there may be reference loops and that would
    // panic.
    //
    // These analyses include all bases and members of each class.
    let mut all_items_found: HashMap<QualifiedName, ItemsFound> = HashMap::new();
    let claimed_for_instantiable = |name: &ApiName| ItemsFound {
        constructors_inheritable_from: Vec::new(),
        default_constructor: SpecialMemberFound::Implicit,
        destructor: SpecialMemberFound::Implicit,
        const_copy_constructor: SpecialMemberFound::NotPresent,
        non_const_copy_constructor: SpecialMemberFound::NotPresent,
        move_constructor: SpecialMemberFound::NotPresent,
        const_move_constructor: None,
        const_rvalue_construction: ConstRvalueConstruction::MayCompile,
        move_constructible: false,
        move_constructible_in_subclass: false,
        moves_or_destroys_deprecated: false,
        // Nothing is known of the members, so nothing says destroying one
        // does nothing.
        destructor_is_trivial: false,
        default_initialization: DefaultInitialization::LeavesUnset,
        name: Some(name.clone()),
        why_no_constructors: WhyNoConstructors::default(),
    };
    let instantiables: HashMap<&QualifiedName, &ApiName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::ConcreteType { name, .. } if instantiable_concrete_types.contains(&name.name) => {
                Some((&name.name, name))
            }
            _ => None,
        })
        .collect();

    for entry in fields_and_bases_first(entries.iter()) {
        if let ClassEntry {
            name,
            declarations,
            // `TypeKind::Opaque` belongs here too, even though nothing
            // of its fields or bases survived for the C++ rules to run
            // over: the explicit declarations are a separate channel
            // which opacity leaves alone, and the branch below already
            // knows how to work from those alone. Leaving such a type
            // out altogether meant `PublicConstructors::default()`,
            // which says "no accessible destructor" - and so no
            // `impl UniquePtr<T> {}` for cxx to hang `UniquePtrTarget`
            // on, while every signature mentioning
            // `std::unique_ptr<T>` still said `UniquePtr<T>`.
            kind:
                kind @ (crate::conversion::api::TypeKind::Abstract
                | crate::conversion::api::TypeKind::Pod
                | crate::conversion::api::TypeKind::NonPod
                | crate::conversion::api::TypeKind::Opaque),
            instantiation_bases,
            instantiation_base_uses,
            field_info,
            unconverted_fields,
            bitfields,
            num_generics: 0usize,
            has_rvalue_reference_fields,
            specialization,
            unchecked_initializers,
            ..
        } = entry
        {
            let bases = graph.base_edges(declarations);
            let has_unnamed_base = graph.has_unnamed_base(declarations);
            let find_explicit = |kind: ExplicitKind| -> Option<&ExplicitFound> {
                explicits.get(&ExplicitType {
                    ty: declarations.clone(),
                    kind,
                })
            };
            // `implicit_copy` is the implicit rules' answer for `T(const T&)`,
            // or `None` where they could not be run.
            let const_rvalue_construction_here = |implicit_copy: Option<SpecialMemberFound>| {
                const_rvalue_construction(&ConstRvalueFacts {
                    declared: const_rvalue_constructors
                        .get(declarations)
                        .copied()
                        .unwrap_or_default(),
                    declares_another_copy: find_explicit(ExplicitKind::NonConstCopyConstructor)
                        .is_some()
                        || const_volatile_copy_constructors.contains_key(declarations),
                    declares_a_move: find_explicit(ExplicitKind::MoveConstructor).is_some()
                        || find_explicit(ExplicitKind::MoveAssignmentOperator).is_some(),
                    takes_nothing_else: bases.is_empty()
                        && !has_unnamed_base
                        && find_explicit(ExplicitKind::OtherConstructor).is_none()
                        && !defaults_taking_arguments.contains(declarations),
                    implicit_copy,
                })
            };
            // The declared `T(const T&&)` alone: the move constructor slot
            // holds `T(T&&)` as well.
            let const_move_constructor_here = || {
                const_rvalue_constructors
                    .get(declarations)
                    .and_then(|declared| declared.moves)
                    .map(const_move_found)
            };
            // Whether an rvalue of this class reaches its copy constructor where
            // it declares no move constructor.
            let templates_leave_an_rvalue = own_object_templates
                .leave_an_rvalue_to_the_copy(declarations, IfUnknown::for_class(*specialization));
            // Whether the class's `T(const T&)` is certain to exist and be
            // callable by `caller`: declared taking `const T&`, and either
            // written out or `= default`ed where the rules below kept it; or
            // implicit and not deleted, which the same rules decide. Where they
            // could not run, a `= default`ed one arrives as not present.
            let copy_serves_a_move =
                |caller: Caller, const_copy_constructor: SpecialMemberFound| {
                    !copy_slot_takes_volatile.contains(declarations)
                        && templates_leave_an_rvalue
                        && match find_explicit(ExplicitKind::ConstCopyConstructor) {
                            Some(ExplicitFound::UserDefined(_) | ExplicitFound::Defaulted(_)) => {
                                caller.may_call(const_copy_constructor)
                            }
                            None => const_copy_constructor.exists_implicit(),
                            Some(_) => false,
                        }
                };
            // What the class's move constructor is to what holds one. C++ takes
            // an rvalue to a constructor template where the class has no
            // `T(T&&)` or the one it has is `= default` and deleted, and
            // compiles the template's body only then.
            let unless_a_template_moves = |move_constructor: SpecialMemberFound| {
                let has_none = move_constructor.is_deleted()
                    && matches!(
                        find_explicit(ExplicitKind::MoveConstructor),
                        None | Some(ExplicitFound::Defaulted(_))
                    );
                if has_none && own_object_templates.may_take_an_rvalue(declarations) {
                    SpecialMemberFound::Unchecked
                } else {
                    move_constructor
                }
            };
            // `move_constructible` and `move_constructible_in_subclass`.
            let move_constructible =
                |caller: Caller,
                 move_constructor: SpecialMemberFound,
                 const_copy_constructor: SpecialMemberFound| {
                    is_move_constructible(
                        caller,
                        move_constructor,
                        find_explicit(ExplicitKind::MoveConstructor).is_some(),
                        copy_serves_a_move(caller, const_copy_constructor),
                    )
                };
            let is_deprecated = |kind: ExplicitKind| {
                deprecated.contains(&ExplicitType {
                    ty: declarations.clone(),
                    kind,
                })
            };
            // Which of the two moves one is `move_constructible`'s answer.
            let moves_or_destroys_deprecated = |move_constructor: SpecialMemberFound| {
                is_deprecated(ExplicitKind::Destructor)
                    || is_deprecated(if move_constructor.callable_any() {
                        ExplicitKind::MoveConstructor
                    } else {
                        ExplicitKind::ConstCopyConstructor
                    })
            };
            let get_items_found = |qn: &QualifiedName| -> Option<ItemsFound> {
                if enums.contains(qn) {
                    Some(ItemsFound {
                        constructors_inheritable_from: Vec::new(),
                        default_constructor: SpecialMemberFound::NotPresent,
                        destructor: SpecialMemberFound::Implicit,
                        const_copy_constructor: SpecialMemberFound::Implicit,
                        non_const_copy_constructor: SpecialMemberFound::NotPresent,
                        move_constructor: SpecialMemberFound::Implicit,
                        const_move_constructor: None,
                        const_rvalue_construction: ConstRvalueConstruction::MayCompile,
                        move_constructible: true,
                        move_constructible_in_subclass: true,
                        moves_or_destroys_deprecated: false,
                        // An enum is an integer with a name on it.
                        destructor_is_trivial: true,
                        default_initialization: DefaultInitialization::LeavesUnset,
                        name: Some(name.clone()),
                        why_no_constructors: WhyNoConstructors::default(),
                    })
                } else if let Some(constructor_details) = known_types().get_constructor_details(qn)
                {
                    Some(known_type_items_found(&constructor_details))
                } else {
                    all_items_found.get(qn).cloned()
                }
            };
            // What `ty` has as a base or member, whose class C++ has to move
            // with it. A copy constructor moves one only where it is known to
            // be what overload resolution picks.
            let get_subobject_items_found = |ty: &QualifiedName| {
                let mut items_found = get_items_found(ty)?;
                if !own_object_templates.leave_an_rvalue_to_the_copy(
                    declarations_of(&declared_as, ty),
                    IfUnknown::NotPicked,
                ) {
                    let moves = items_found.move_constructor;
                    items_found.move_constructible = Caller::Outside.may_call(moves);
                    items_found.move_constructible_in_subclass = Caller::Subclass.may_call(moves);
                }
                Some(items_found)
            };
            // The name of the type a field is declared with, where it has one
            // we could look up. Kept alongside each field's analysis so that
            // we can name the culprit if it turns out to block a constructor.
            //
            // An array is asked about by its innermost element type, since
            // holding `T arr[2][3]` runs C++'s rules over `T` just as holding
            // one `T` would.
            //
            // A field whose element type is a pointer therefore answers `None`
            // and drops out of `fields_items_found` below, which makes the
            // count mismatch and costs the struct every implicit special member
            // - even though a pointer element deletes none of them. A plain
            // pointer field avoids that through `TypeKind::Pointer` in the
            // match below, which an array cannot reach because
            // `TypeConverter::convert_type` labels every array
            // `TypeKind::Regular`. The element is still a `Type::Ptr` here and
            // could be matched for, so this is a gap that could be closed at
            // this site alone. It is not new: the hand-written peel this
            // replaced already followed one-dimensional arrays and already
            // failed on a pointer element. It is left for a change that can
            // test it in its own right.
            let field_type_name = |field_info: &FieldInfo| -> Option<QualifiedName> {
                match array_element_type(&field_info.ty) {
                    Type::Path(ref qn) => Some(QualifiedName::from_type_path(
                        vector_path(qn, &vector_definitions).unwrap_or(qn),
                    )),
                    _ => rust_str_member(field_info),
                }
            };
            // A member of a type C++ never copies or moves, which
            // `std::atomic<T>` is, has neither, however bindgen wrote it: a
            // blob of bytes, which is otherwise taken to be copyable and
            // movable with C++ asked, or a specialization autocxx otherwise
            // cannot see into, as libstdc++'s are. Asking would cost a
            // directive, and cxx's `std::vector` glue moves elements where
            // nothing asks.
            let never_copied_or_moved = |field_info: &FieldInfo| {
                field_info
                    .instantiated_template
                    .as_deref()
                    .is_some_and(is_never_copied_or_moved)
            };
            // What default-initializing this member does to its value. Only a
            // class type can say, a scalar being left indeterminate; a
            // lowered `std::array`, a blob and a type C++ never copies or
            // moves are not asked. A field bindgen adds stands for no member,
            // but one of them for a virtual table pointer.
            let member_default_initialization = |field_info: &FieldInfo| {
                if field_info.bindgen_synthetic {
                    if field_info.name.as_deref() == Some("vtable_") {
                        DefaultInitialization::GivesValue
                    } else {
                        DefaultInitialization::HasNothingToSet
                    }
                } else if field_info.has_default_initializer {
                    DefaultInitialization::GivesValue
                } else if holds_a_value(field_info)
                    && !field_info.holds_std_array
                    && !field_info.holds_blob
                    && !never_copied_or_moved(field_info)
                {
                    field_type_name(field_info)
                        .and_then(|ty| get_items_found(&ty))
                        .map_or(DefaultInitialization::LeavesUnset, |items_found| {
                            items_found.default_initialization
                        })
                } else {
                    DefaultInitialization::LeavesUnset
                }
            };
            // Default-initialization calls a default constructor the class
            // provides: one it declares, not `= default` on that declaration
            // and not deleted, which alone gives it a value.
            // A constructor template callable with no arguments is one. One of
            // a class template which something may constrain is left out, as
            // the classes holding or deriving from its instantiations claim
            // only what is known; a class's own is offered, for C++ to check.
            let default_constructor_template = default_constructor_templates
                .get(declarations)
                .filter(|template| !(*specialization && template.may_be_constrained));
            let provides_default_constructor = matches!(
                find_explicit(ExplicitKind::DefaultConstructor),
                Some(ExplicitFound::UserDefined(_) | ExplicitFound::InstantiatedOnUse(_))
            ) || default_constructor_template
                .is_some_and(|template| template.found().exists() && !template.may_be_constrained);
            // The instantiations among the bases, where `instantiable!` names
            // every one autocxx cannot otherwise name: each has what that
            // directive claims for it, as below.
            let claimed_bases: Vec<(String, ItemsFound)> =
                if instantiation_base_uses.claims_special_members() {
                    instantiation_base_uses
                        .uses
                        .iter()
                        .filter_map(|base| {
                            let name = instantiables.get(&base.concrete)?;
                            Some((
                                format!("base class `{}`", base.base),
                                claimed_for_instantiable(name),
                            ))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            let claims_every_unnamed_base = !claimed_bases.is_empty()
                && claimed_bases.len() == instantiation_base_uses.uses.len();
            // Where no directive does, each implicit instantiation among the
            // bases is asked about as the specialization it is.
            let instantiations = specialization_bases
                .get(&name.name)
                .map_or(&[][..], Vec::as_slice);
            let specialization_bases_found: Vec<(String, ItemsFound)> = if claimed_bases.is_empty()
                && (!graph.has_other_unnamed_base(declarations)
                    || instantiations.len() == graph.unnamed_base_count(declarations))
            {
                instantiations
                    .iter()
                    .map_while(|base| {
                        Some((
                            base.description.clone(),
                            specializations_found.get(base.entry.as_ref()?)?.clone(),
                        ))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let understands_every_unnamed_base = claims_every_unnamed_base
                || (!instantiations.is_empty()
                    && specialization_bases_found.len() == instantiations.len());
            // A base is asked about by the class its name finally resolves
            // to, because C++'s rules run over that class and `Alias` in
            // `struct D : Alias {}` is not a class. Fields deliberately do not
            // get the same treatment: an alias can add `const` to what it
            // names, which changes the answers here and which bindgen does not
            // report, so following one for a field would run the rules over a
            // type the field is not. `field_info.is_const` is what carries that
            // difference, and `fields_items_found` below acts on it.
            let mut bases_items_found: Vec<(String, ItemsFound)> = bases
                .iter()
                .map_while(|base| {
                    Some((
                        describe_base(base.name(BaseNaming::Reported)),
                        get_subobject_items_found(base.name(BaseNaming::Resolved))?,
                    ))
                })
                .collect();
            let named_bases_found = bases_items_found.len();
            let claimed_descriptions: Vec<String> = claimed_bases
                .iter()
                .map(|(described, _)| described.clone())
                .collect();
            bases_items_found.extend(claimed_bases);
            bases_items_found.extend(specialization_bases_found);
            // What `instantiable!` leaves unclaimed is not something C++ was
            // seen to withhold.
            let unclaimed = |why: Option<WhyNoSpecialMember>| match why {
                Some(WhyNoSpecialMember::DependencyLacksIt { dependency, .. })
                    if claimed_descriptions.contains(&dependency) =>
                {
                    Some(WhyNoSpecialMember::NotClaimedForInstantiationBase(
                        dependency,
                    ))
                }
                other => other,
            };
            // A `std::vector` field whose type did not convert, such as one of
            // `std::unique_ptr`, is asked about as a vector where its element
            // is known to have no copy constructor: `std::vector` declares a
            // copy whatever the element, so C++'s own check cannot see that.
            // Any other is left out, as it always was: what its type allows
            // is then checked in the generated C++.
            let understood_unconverted: Vec<&FieldInfo> = unconverted_fields
                .iter()
                .filter(|field| {
                    if never_copied_or_moved(field) {
                        return true;
                    }
                    let Type::Path(vector) = array_element_type(&field.ty) else {
                        return false;
                    };
                    vector_path(vector, &vector_definitions)
                        .and_then(first_type_argument)
                        .and_then(|element| match element {
                            Type::Path(element) => {
                                get_items_found(&QualifiedName::from_type_path(element))
                            }
                            _ => None,
                        })
                        .is_some_and(|element| {
                            !element.const_copy_constructor.callable_any()
                                && !element.non_const_copy_constructor.callable_any()
                        })
                })
                .collect();
            let element_is_copyable = |vector: &syn::TypePath| {
                first_type_argument(vector).is_some_and(|element| {
                    vector_element_is_copyable(element, &vector_definitions, &get_items_found)
                })
            };
            let fields_items_found: Vec<(String, ItemsFound)> = field_info
                .iter()
                .chain(understood_unconverted.iter().copied())
                .filter_map(|field_info| {
                    let ty = field_type_name(field_info);
                    let mut items_found = match field_info.type_kind {
                        _ if rust_str_member(field_info).is_some() => get_items_found(ty.as_ref()?),
                        _ if never_copied_or_moved(field_info) => {
                            Some(never_copied_or_moved_items_found(name))
                        }
                        TypeKind::Regular | TypeKind::SubclassHolder(_) => {
                            let ty = ty.as_ref()?;
                            get_subobject_items_found(ty).or_else(|| {
                                // A specialization's members are the
                                // template's only where it is instantiated
                                // from the primary template.
                                matches!(
                                    field_info.instantiation,
                                    Some(InstantiationKind::Implicit)
                                )
                                .then(|| specializations_found.get(ty).cloned())
                                .flatten()
                            })
                        }
                        // A pointer field does not delete the implicit default constructor: it is
                        // simply left uninitialized. bindgen tells pointers and references apart for
                        // us by wrapping the latter in its `__bindgen_marker_Reference` /
                        // `__bindgen_marker_RValueReference` markers, which the type converter turns
                        // into the reference `TypeKind`s below, so a `TypeKind::Pointer` here really
                        // is a C++ pointer. Treating it like a reference silently suppressed `new()`
                        // for any struct with a pointer member.
                        // See https://github.com/google/autocxx/issues/1366.
                        TypeKind::Pointer => Some(ItemsFound {
                            constructors_inheritable_from: Vec::new(),
                            default_constructor: SpecialMemberFound::Implicit,
                            destructor: SpecialMemberFound::Implicit,
                            const_copy_constructor: SpecialMemberFound::Implicit,
                            non_const_copy_constructor: SpecialMemberFound::NotPresent,
                            move_constructor: SpecialMemberFound::Implicit,
                            const_move_constructor: None,
                            const_rvalue_construction: ConstRvalueConstruction::MayCompile,
                            move_constructible: true,
                            move_constructible_in_subclass: true,
                            moves_or_destroys_deprecated: false,
                            // Destroying a pointer does not destroy the
                            // pointee; C++ leaves that to whoever owns it.
                            destructor_is_trivial: true,
                            default_initialization: DefaultInitialization::LeavesUnset,
                            name: Some(name.clone()),
                            why_no_constructors: WhyNoConstructors::default(),
                        }),
                        // A reference field, by contrast, does delete the implicit default
                        // constructor unless it has a default member initializer.
                        TypeKind::Reference
                        | TypeKind::MutableReference
                        | TypeKind::RValueReference => Some(ItemsFound {
                            constructors_inheritable_from: Vec::new(),
                            default_constructor: SpecialMemberFound::NotPresent,
                            destructor: SpecialMemberFound::Implicit,
                            const_copy_constructor: SpecialMemberFound::Implicit,
                            non_const_copy_constructor: SpecialMemberFound::NotPresent,
                            move_constructor: SpecialMemberFound::Implicit,
                            const_move_constructor: None,
                            const_rvalue_construction: ConstRvalueConstruction::MayCompile,
                            move_constructible: true,
                            move_constructible_in_subclass: true,
                            moves_or_destroys_deprecated: false,
                            // As for a pointer: a reference member binds to
                            // something it does not own.
                            destructor_is_trivial: true,
                            default_initialization: DefaultInitialization::LeavesUnset,
                            name: Some(name.clone()),
                            why_no_constructors: WhyNoConstructors::default(),
                        }),
                    }?;
                    // `std::vector` declares `vector(const vector&)` whatever
                    // the element, and copying one copies each element from a
                    // `const` lvalue ([container.reqmts]), so a vector member
                    // is copied exactly where its element type can be.
                    if let Some(vector) = match array_element_type(&field_info.ty) {
                        Type::Path(path) => vector_path(path, &vector_definitions),
                        _ => None,
                    } {
                        if element_is_copyable(vector) {
                            items_found.const_copy_constructor =
                                SpecialMemberFound::Explicit(CppVisibility::Public);
                            items_found.const_rvalue_construction =
                                ConstRvalueConstruction::MayCompile;
                        }
                    }
                    // A member with a default member initializer is built by
                    // it, so what its own type can do about being default
                    // constructed is not what C++ asks. Its destructor still
                    // is, which is why only this one slot is overridden.
                    // google/autocxx#816.
                    // A specialization's may be `{}`, which calls the default
                    // constructor of a class.
                    let initialized_by_value =
                        !specialization || ty.as_ref().is_some_and(|ty| enums.contains(ty));
                    if field_info.has_default_initializer && initialized_by_value {
                        items_found.default_constructor = SpecialMemberFound::Implicit;
                    }
                    // What moves a `const` or `volatile` field where neither
                    // `M(const M&)` nor `M(M&&)` does.
                    let moved_by_no_copy = if !field_info.holds_std_array
                        && ty.as_ref().is_some_and(|ty| {
                            own_object_templates
                                .may_take_an_rvalue(declarations_of(&declared_as, ty))
                        }) {
                        SpecialMemberFound::Unchecked
                    } else {
                        SpecialMemberFound::NotPresent
                    };
                    // The rest of this analysis asks what a type can do. A
                    // `const` field is not that type: moving from it yields a
                    // `const M&&`, which binds to `M(const M&&)` if the class
                    // declared one and otherwise to `M(const M&)`. `M(M&&)`
                    // never runs for it, and neither does `M(M&)`, which cannot
                    // take a const lvalue at all. Answer for the field rather
                    // than for its type.
                    //
                    // The default constructor is left alone here: C++ withdraws
                    // it for a `const` field which is not
                    // const-default-constructible, which `const_field` below
                    // decides.
                    if field_info.is_const {
                        // Only where the class declared no `M(const M&&)` at
                        // all does the const xvalue reach `M(const M&)`. Where
                        // it declared one which cannot be called, that is the
                        // answer: C++ defines the containing move constructor
                        // as deleted, and a deleted move is what the whole
                        // class then has, however copyable this field is.
                        // `M(const volatile M&)` binds to no rvalue
                        // ([dcl.init.ref]/5), and a constructor template may
                        // bind one more closely than `M(const M&)`. A
                        // `std::array` is a class of its own, whose implicit
                        // copy takes `const array&`.
                        let copy_is_not_picked = !field_info.holds_std_array
                            && ty.as_ref().is_some_and(|ty| {
                                let declarations = declarations_of(&declared_as, ty);
                                copy_slot_takes_volatile.contains(declarations)
                                    || !own_object_templates.leave_an_rvalue_to_the_copy(
                                        declarations,
                                        IfUnknown::for_class(declared_as.contains_key(ty)),
                                    )
                            });
                        items_found.move_constructor = items_found
                            .const_move_constructor
                            .unwrap_or(if copy_is_not_picked {
                                moved_by_no_copy
                            } else {
                                items_found.const_copy_constructor
                            });
                        items_found.non_const_copy_constructor = SpecialMemberFound::NotPresent;
                        items_found.move_constructible =
                            items_found.move_constructor.callable_any();
                        items_found.move_constructible_in_subclass =
                            items_found.move_constructor.callable_subclass();
                    }
                    // A `volatile` field is not its type either, and the
                    // qualifier is stricter than `const`. C++ direct-initializes
                    // each member from the corresponding member of the source
                    // ([class.copy.ctor]/15.3), so a copy of the containing class
                    // reads a `const volatile M` lvalue and a move reads a
                    // `volatile M` xvalue. Where overload resolution finds no
                    // usable candidate for that, C++ defines the containing
                    // constructor as deleted ([class.copy.ctor]/10.1).
                    //
                    // The two directions do not come out the same.
                    //
                    // The copy survives if M declared a constructor taking a
                    // `const volatile M&`, that being the one reference the
                    // lvalue binds to; [class.copy.ctor]/7 names that spelling
                    // alongside `const M&` for this reason.
                    //
                    // The member's own move is withdrawn either way. Only a
                    // reference whose referent is volatile-qualified can bind
                    // the xvalue - an lvalue reference binds to an rvalue only
                    // where it is const-qualified and *not* volatile-qualified
                    // ([dcl.init.ref]/5.2), so `M(const volatile M&)` does not
                    // take one, and `M(const M&)` and `M(M&&)` drop the
                    // qualifier. An `M(volatile M&&)` would take it and C++ does
                    // keep the containing move for one; nothing here records
                    // that spelling, and the conservative answer is given
                    // instead. See
                    // `test_volatile_class_member_conservative_where_cpp_keeps_more`.
                    //
                    // That deletes the containing class's move constructor, not
                    // its move: the class still moves where its own copy
                    // constructor is callable, which is decided for the whole
                    // class below. It cannot be decided here, since another
                    // member may delete that copy.
                    //
                    // Only a member held by value, and only of class type: C++
                    // copies a scalar by reading it, which is the volatile
                    // access the qualifier asks for, so a built-in, an
                    // enumeration or a pointer deletes nothing.
                    // `copyable_from_volatile` is the question the field
                    // accessors ask of a `volatile` member, and the two answers
                    // have to agree.
                    //
                    // After the `const` rule, not before: a `const volatile`
                    // member is answered by this one, an `M(const M&&)` being no
                    // more able to bind a `volatile` xvalue than `M(const M&)`.
                    let volatile_member_of_class_type = field_info.is_volatile
                        && holds_a_value(field_info)
                        && (field_info.holds_std_array
                            || !ty.as_ref().is_some_and(|ty| {
                                enums.contains(ty) || known_types().copyable_from_volatile(ty)
                            }));
                    if volatile_member_of_class_type {
                        // A lowered `std::array` is a class whose constructors
                        // nothing here reports: `ty` is the element type, which
                        // is what a C array would be asked about, and the
                        // element's constructors are not the array's. So the
                        // rescue is not available to one: `std::array`'s own
                        // implicit copy constructor binds no volatile source
                        // whichever form C++ gives it.
                        //
                        // Otherwise the member is copied by the class's
                        // `T(const volatile T&)`, which no other copy
                        // constructor it declares stands in for
                        // ([over.ics.rank]/3.2.6): one `= default` is
                        // deleted, as no implicit copy constructor takes that
                        // parameter ([dcl.fct.def.default]/2).
                        let const_volatile_copy = ty
                            .as_ref()
                            .filter(|_| !field_info.holds_std_array)
                            .and_then(|ty| {
                                const_volatile_copy_constructors
                                    .get(declarations_of(&declared_as, ty))
                            })
                            .copied()
                            .flatten();
                        items_found.const_copy_constructor = match const_volatile_copy {
                            Some(found) => found_if_user_defined(Some(&found)),
                            None => SpecialMemberFound::NotPresent,
                        };
                        items_found.non_const_copy_constructor = SpecialMemberFound::NotPresent;
                        items_found.move_constructor = moved_by_no_copy;
                        items_found.move_constructible = false;
                        items_found.move_constructible_in_subclass = false;
                    }
                    let description = match &field_info.instantiated_template {
                        // The type the blob was widened to is not the member's,
                        // and a specialization is named by its template.
                        Some(template)
                            if field_info.holds_blob || never_copied_or_moved(field_info) =>
                        {
                            format!(
                                "{} of a `{template}` type",
                                describe_field(field_info, None)
                            )
                        }
                        _ => describe_field(field_info, ty.as_ref()),
                    };
                    Some((description, items_found))
                })
                .collect();
            let has_rvalue_reference_fields = *has_rvalue_reference_fields;
            // A reference member is the only field whose stand-in analysis
            // above reports "no default constructor". Explaining it in those
            // terms would name a Rust type the user never wrote, so keep hold
            // of the field itself and report it in C++'s terms instead.
            let reference_field = field_info
                .iter()
                .find(|field| {
                    (!field.has_default_initializer || *specialization)
                        && rust_str_member(field).is_none()
                        && matches!(
                            field.type_kind,
                            TypeKind::Reference
                                | TypeKind::MutableReference
                                | TypeKind::RValueReference
                        )
                })
                .map(|field| WhyNoSpecialMember::ReferenceField {
                    field: field.name.clone(),
                });
            // A `const` member is the other field which deletes the implicit
            // default constructor without its own analysis saying so: the
            // type it qualifies may be default-constructible, but
            // default-initializing a `const` object has to give it a value,
            // which a scalar is not given and a class only where its
            // [`DefaultInitialization`] says so. bindgen
            // reports the qualifier through its `__bindgen_marker_Const`
            // wrapper, which the type converter strips and records - except on
            // a bitfield, which gets no field of its own type for the marker
            // to land on, so those come from bindgen's per-member report
            // instead. A bitfield is a scalar.
            let const_field = field_info
                .iter()
                .filter(|field| {
                    field.is_const
                        && member_default_initialization(field) != DefaultInitialization::GivesValue
                })
                .map(|field| field.name.clone())
                .chain(
                    bitfields
                        .iter()
                        .filter(|bitfield| {
                            bitfield.is_const && !bitfield.has_default_member_initializer
                        })
                        .map(|bitfield| bitfield.name.clone()),
                )
                .next()
                .map(|field| WhyNoSpecialMember::ConstField { field });
            let virtual_base_held_twice =
                virtual_bases_held_twice
                    .get(&name.name)
                    .map(|held| match &held.unseen {
                        None => WhyNoSpecialMember::VirtualBaseHeldTwiceOnMsvc {
                            base: held.base.to_cpp_name(),
                        },
                        Some(unseen) => WhyNoSpecialMember::VirtualBaseMayBeHeldTwiceOnMsvc {
                            base: held.base.to_cpp_name(),
                            unseen: unseen.describe_from(&name.name),
                        },
                    });

            // Check that all the bases and field types are known first. This combined with
            // iterating via [`depth_first`] means we can safely search in `items_found` for all of
            // them.
            //
            // Conservatively, we will not acknowledge the existence of most defaulted or implicit
            // special member functions for any struct/class where we don't fully understand all
            // field types.  However, we can still look for explictly declared versions and use
            // those. See below for destructors.
            //
            // We need to extend our knowledge to understand the constructor behavior of things in
            // known_types.rs, then we'll be able to cope with types which contain strings,
            // unique_ptrs etc.
            // An opaque type is the extreme of the same case: bindgen left it
            // one field, a blob of bytes, and that blob is not the class's
            // members. Said outright rather than left to the field count to
            // notice, because the blob's Rust type may well be one this
            // analysis does understand - a four-byte blob arrives as a `u32` -
            // in which case the counts would match and the C++ rules would be
            // run over a fiction.
            //
            // The same fiction is reachable one field at a time, when bindgen
            // could name the class but not one member's type and substituted a
            // blob for that member alone. `TypeKind::Opaque` marks only the
            // whole-struct case, and a per-field blob is indistinguishable here
            // from a real member of the type it was widened to. The conclusions
            // drawn are checked in C++ regardless - a constructor claimed in
            // error emits a placement-new that will not compile, and trivial
            // destruction is re-asserted by
            // `codegen_cpp::generate_trivial_destructor_assertion` - so this is
            // left as it is rather than given a second opacity flag.
            let is_opaque = matches!(kind, crate::conversion::api::TypeKind::Opaque);
            let items_found = if is_opaque
                // A base bindgen reported but could not name is missing from
                // `bases` entirely, so the count below would agree while the
                // set was short of an ancestor.
                || (has_unnamed_base && !understands_every_unnamed_base)
                || named_bases_found != bases.len()
                || fields_items_found.len() != field_info.len() + understood_unconverted.len()
                // The `const` rules below read `field_info` alone.
                || understood_unconverted.iter().any(|field| field.is_const)
            {
                let is_explicit = |kind: ExplicitKind| -> SpecialMemberFound {
                    match find_explicit(kind) {
                        None => SpecialMemberFound::NotPresent,
                        // We don't understand this class's bases and members,
                        // so we can't run the rules which decide whether a
                        // `= default`ed member is deleted. Assume it is.
                        Some(
                            ExplicitFound::Deleted
                            | ExplicitFound::Multiple
                            | ExplicitFound::Defaulted(_),
                        ) => SpecialMemberFound::NotPresent,
                        found @ Some(
                            ExplicitFound::UserDefined(_) | ExplicitFound::InstantiatedOnUse(_),
                        ) => found_if_user_defined(found),
                    }
                };
                let items_found = ItemsFound {
                    constructors_inheritable_from: Vec::new(),
                    default_constructor: is_explicit(ExplicitKind::DefaultConstructor),
                    // The destructor is the one member we're optimistic about
                    // for a class like this. Assuming unknown types have one is
                    // common and lets us generate UniquePtr wrappers for them;
                    // assuming they don't would withdraw ownership from a great
                    // many types we handle perfectly well today.
                    //
                    // The cost is the same as it has always been: if the unknown
                    // type turns out not to have an accessible destructor, the
                    // C++ we generate won't compile. Maybe we should have a way
                    // to disable that?
                    //
                    // A `= default`ed destructor rides along with that
                    // optimism, and is the one place a `= default` isn't put
                    // through the C++ rules the way google/autocxx#815 asks -
                    // we can't run them without knowing the bases and members
                    // whose destructors decide the answer. Writing
                    // `~T() = default;` says exactly what writing nothing says,
                    // so it would make no sense to treat the two differently
                    // here, and this arm follows the `None` one above. Deciding
                    // it properly needs the same thing the surrounding
                    // conservatism needs: understanding these field types in the
                    // first place. Remaining google/autocxx#815 scope. A
                    // known base or member whose destructor stands in the
                    // way still answers it.
                    destructor: match find_explicit(ExplicitKind::Destructor) {
                        None | Some(ExplicitFound::Defaulted(_))
                            if !subobjects_allow_destruction(
                                &bases_items_found,
                                &fields_items_found,
                            ) =>
                        {
                            SpecialMemberFound::NotPresent
                        }
                        None => SpecialMemberFound::Implicit,
                        // If there are multiple destructors, assume that one of them will be
                        // selected by overload resolution.
                        Some(ExplicitFound::Multiple) => {
                            SpecialMemberFound::Explicit(CppVisibility::Public)
                        }
                        Some(ExplicitFound::Deleted) => SpecialMemberFound::NotPresent,
                        // A declared destructor, defaulted or not, at least
                        // tells us how visible it is.
                        Some(
                            ExplicitFound::UserDefined(visibility)
                            | ExplicitFound::InstantiatedOnUse(visibility)
                            | ExplicitFound::Defaulted(visibility),
                        ) => SpecialMemberFound::Explicit(*visibility),
                    },
                    const_copy_constructor: is_explicit(ExplicitKind::ConstCopyConstructor),
                    non_const_copy_constructor: is_explicit(ExplicitKind::NonConstCopyConstructor),
                    move_constructor: unless_a_template_moves(is_explicit(
                        ExplicitKind::MoveConstructor,
                    )),
                    // Not understanding this class's fields says nothing
                    // about a constructor it declared, and the line above
                    // keeps the user-defined one.
                    const_move_constructor: const_move_constructor_here(),
                    const_rvalue_construction: const_rvalue_construction_here(None),
                    move_constructible: move_constructible(
                        Caller::Outside,
                        is_explicit(ExplicitKind::MoveConstructor),
                        is_explicit(ExplicitKind::ConstCopyConstructor),
                    ),
                    move_constructible_in_subclass: move_constructible(
                        Caller::Subclass,
                        is_explicit(ExplicitKind::MoveConstructor),
                        is_explicit(ExplicitKind::ConstCopyConstructor),
                    ),
                    moves_or_destroys_deprecated: moves_or_destroys_deprecated(is_explicit(
                        ExplicitKind::MoveConstructor,
                    )),
                    // We don't know all this class's bases and fields, so we
                    // cannot know that none of them has a destructor to run.
                    // The optimism above about the destructor *existing* is
                    // safe in a way optimism here would not be: assuming a
                    // destructor exists costs a compile error if it doesn't,
                    // whereas assuming it does nothing would silently not call
                    // one that does something.
                    destructor_is_trivial: false,
                    // A default constructor the class provides answers
                    // whatever its members are.
                    default_initialization: DefaultInitialization::gives_value_if(
                        provides_default_constructor,
                    ),
                    name: Some(name.clone()),
                    // This is the case google/autocxx#1034 is about: a type
                    // with no constructors at all and, until now, nothing at
                    // all in the bindings to say why. Name the bases and
                    // fields we couldn't work out, so that the user can go
                    // and add them to a `generate!` directive.
                    why_no_constructors: {
                        let reason = if is_opaque {
                            // Naming the blob would say nothing, and the
                            // advice which comes with the other reason -
                            // `generate!` the type we didn't understand - is
                            // advice to undo what the user asked for.
                            WhyNoSpecialMember::DeclaredOpaque
                        } else if has_unnamed_base {
                            // `generate!` cannot help here either: the base
                            // has no name to give it.
                            WhyNoSpecialMember::InstantiationBase(instantiation_bases.to_vec())
                        } else {
                            WhyNoSpecialMember::DependenciesNotUnderstood(unknown_dependencies(
                                bases,
                                field_info,
                                get_items_found,
                                field_type_name,
                            ))
                        };
                        let why = |found| {
                            matches!(found, SpecialMemberFound::NotPresent).then(|| reason.clone())
                        };
                        WhyNoConstructors {
                            default_constructor: why(is_explicit(ExplicitKind::DefaultConstructor)),
                            // Either shape of copy constructor will do, so
                            // only report one as missing when neither is here.
                            copy_constructor: why(is_explicit(ExplicitKind::ConstCopyConstructor))
                                .and_then(|_| {
                                    why(is_explicit(ExplicitKind::NonConstCopyConstructor))
                                }),
                            move_constructor: why(is_explicit(ExplicitKind::MoveConstructor)),
                        }
                    },
                };
                log::info!(
                    "Special member functions (explicits only) found for {name:?}: {items_found:?}"
                );
                (items_found, false)
            } else {
                // If no user-declared constructors of any kind are provided for a class type (struct, class, or union),
                // the compiler will always declare a default constructor as an inline public member of its class.
                //
                // The implicitly-declared or defaulted default constructor for class T is defined as deleted if any of the following is true:
                // T has a member of reference type without a default initializer.
                // T has a non-const-default-constructible const member without a default member initializer.
                // T has a member (without a default member initializer) which has a deleted default constructor, or its default constructor is ambiguous or inaccessible from this constructor.
                // T has a direct or virtual base which has a deleted default constructor, or it is ambiguous or inaccessible from this constructor.
                // T has a direct or virtual base or a non-static data member which has a deleted destructor, or a destructor that is inaccessible from this constructor.
                // T is a union with at least one variant member with non-trivial default constructor, and no variant member of T has a default member initializer. // we don't support unions anyway
                // T is a non-union class with a variant member M with a non-trivial default constructor, and no variant member of the anonymous union containing M has a default member initializer.
                // T is a union and all of its variant members are const. // we don't support unions anyway
                //
                // Variant members are the members of anonymous unions.
                let default_constructor = {
                    let explicit = find_explicit(ExplicitKind::DefaultConstructor);
                    // `T() = default;` declares the default constructor no
                    // matter what other constructors the class has. Only the
                    // implicit one waits for there to be none at all.
                    let have_defaulted = is_defaulted(explicit)
                        || (explicit.is_none()
                            && !explicits.iter().any(|(ExplicitType { ty, kind }, _)| {
                                ty == declarations
                                    && match *kind {
                                        ExplicitKind::DefaultConstructor => false,
                                        ExplicitKind::ConstCopyConstructor => true,
                                        ExplicitKind::NonConstCopyConstructor => true,
                                        ExplicitKind::MoveConstructor => true,
                                        ExplicitKind::OtherConstructor => true,
                                        ExplicitKind::Destructor => false,
                                        ExplicitKind::ConstCopyAssignmentOperator => false,
                                        ExplicitKind::NonConstCopyAssignmentOperator => false,
                                        ExplicitKind::MoveAssignmentOperator => false,
                                    }
                            }));
                    if have_defaulted {
                        // Unlike the two arms below, this one does not
                        // step aside for a default member initializer, which
                        // C++ lets bind an rvalue reference just as it binds
                        // an lvalue one. `has_rvalue_reference_fields` is a
                        // whole-struct flag with no field to ask, so an
                        // initialized `T&&` member still costs its class the
                        // `new()` C++ declares for it.
                        let blocker = if has_rvalue_reference_fields {
                            Some(WhyNoSpecialMember::RvalueReferenceField)
                        } else if let Some(reference_field) = reference_field.clone() {
                            Some(reference_field)
                        } else if let Some(const_field) = const_field.clone() {
                            Some(const_field)
                        } else {
                            first_dependency_lacking(&bases_items_found, |items_found| {
                                [
                                    (
                                        SpecialMemberKind::Destructor,
                                        items_found.destructor.callable_subclass(),
                                    ),
                                    (
                                        SpecialMemberKind::DefaultConstructor,
                                        items_found.default_constructor.callable_subclass(),
                                    ),
                                ]
                            })
                            // A field whose own default constructor is missing
                            // stops this one too, unless the field has a
                            // default member initializer - which is credited
                            // where `fields_items_found` is built.
                            .or_else(|| {
                                first_dependency_lacking(&fields_items_found, |items_found| {
                                    [
                                        (
                                            SpecialMemberKind::Destructor,
                                            items_found.destructor.callable_any(),
                                        ),
                                        (
                                            SpecialMemberKind::DefaultConstructor,
                                            items_found.default_constructor.callable_any(),
                                        ),
                                    ]
                                })
                            })
                        };
                        blocker.map_or_else(
                            || (found_as_declared(explicit), None),
                            |blocker| (blocker.found(), Some(blocker)),
                        )
                    } else {
                        let found = default_constructor_template.map_or_else(
                            || found_if_user_defined(explicit),
                            |template| template.found(),
                        );
                        (found, None)
                    }
                };
                let (default_constructor, why_no_default_constructor) = default_constructor;
                // C++ instantiates a default member initializer, as it does
                // the body of a constructor template, only when it is used.
                let default_constructor = if *specialization
                    && default_constructor.callable_subclass()
                    && (*unchecked_initializers || default_constructor_template.is_some())
                {
                    SpecialMemberFound::Unchecked
                } else {
                    default_constructor
                };

                // If no user-declared prospective destructor is provided for a class type (struct, class, or union), the compiler will always declare a destructor as an inline public member of its class.
                //
                // The implicitly-declared or explicitly defaulted destructor for class T is defined as deleted if any of the following is true:
                // T has a non-static data member that cannot be destructed (has deleted or inaccessible destructor)
                // T has direct or virtual base class that cannot be destructed (has deleted or inaccessible destructors)
                // T is a union and has a variant member with non-trivial destructor. // we don't support unions anyway
                // The implicitly-declared destructor is virtual (because the base class has a virtual destructor) and the lookup for the deallocation function (operator delete()) results in a call to ambiguous, deleted, or inaccessible function.
                let destructor = {
                    let explicit = find_explicit(ExplicitKind::Destructor);
                    if explicit.is_none() || is_defaulted(explicit) {
                        if subobjects_allow_destruction(&bases_items_found, &fields_items_found) {
                            found_as_declared(explicit)
                        } else {
                            SpecialMemberFound::NotPresent
                        }
                    } else {
                        found_if_user_defined(explicit)
                    }
                };

                // If no user-defined copy constructors are provided for a class type (struct, class, or union),
                // the compiler will always declare a copy constructor as a non-explicit inline public member of its class.
                // This implicitly-declared copy constructor has the form T::T(const T&) if all of the following are true:
                //  each direct and virtual base B of T has a copy constructor whose parameters are const B& or const volatile B&;
                //  each non-static data member M of T of class type or array of class type has a copy constructor whose parameters are const M& or const volatile M&.
                //
                // The implicitly-declared or defaulted copy constructor for class T is defined as deleted if any of the following conditions are true:
                // T is a union-like class and has a variant member with non-trivial copy constructor; // we don't support unions anyway
                // T has a user-declared move constructor or move assignment operator (this condition only causes the implicitly-declared, not the defaulted, copy constructor to be deleted).
                // T has non-static data members that cannot be copied (have deleted, inaccessible, or ambiguous copy constructors);
                // T has direct or virtual base class that cannot be copied (has deleted, inaccessible, or ambiguous copy constructors);
                // T has direct or virtual base class or a non-static data member with a deleted or inaccessible destructor;
                // T has a data member of rvalue reference type;
                let (const_copy_constructor, non_const_copy_constructor, why_no_copy_constructor) = {
                    let explicit_const = find_explicit(ExplicitKind::ConstCopyConstructor);
                    let explicit_non_const = find_explicit(ExplicitKind::NonConstCopyConstructor);
                    let explicit_move = find_explicit(ExplicitKind::MoveConstructor);

                    let copy_is_defaulted =
                        is_defaulted(explicit_const) || is_defaulted(explicit_non_const);
                    let have_defaulted = (explicit_const.is_none() || is_defaulted(explicit_const))
                        && (explicit_non_const.is_none() || is_defaulted(explicit_non_const));
                    if have_defaulted {
                        let blocker = if has_rvalue_reference_fields {
                            Some(WhyNoSpecialMember::RvalueReferenceField)
                        // A user-declared move constructor or move
                        // assignment operator deletes the *implicitly
                        // declared* copy constructor, but not one the user
                        // asked for with `= default`.
                        } else if !copy_is_defaulted && explicit_move.is_some() {
                            Some(WhyNoSpecialMember::MoveConstructorDeclared)
                        } else if !copy_is_defaulted
                            && find_explicit(ExplicitKind::MoveAssignmentOperator).is_some()
                        {
                            Some(WhyNoSpecialMember::MoveAssignmentDeclared)
                        } else if let Some(held_twice) = virtual_base_held_twice.clone() {
                            Some(held_twice)
                        } else {
                            first_dependency_lacking(&bases_items_found, |items_found| {
                                [
                                    (
                                        SpecialMemberKind::Destructor,
                                        items_found.destructor.callable_subclass(),
                                    ),
                                    (
                                        SpecialMemberKind::CopyConstructor,
                                        items_found.const_copy_constructor.callable_subclass()
                                            || items_found
                                                .non_const_copy_constructor
                                                .callable_subclass(),
                                    ),
                                ]
                            })
                            .or_else(|| {
                                first_dependency_lacking(&fields_items_found, |items_found| {
                                    [
                                        (
                                            SpecialMemberKind::Destructor,
                                            items_found.destructor.callable_any(),
                                        ),
                                        (
                                            SpecialMemberKind::CopyConstructor,
                                            items_found.const_copy_constructor.callable_any()
                                                || items_found
                                                    .non_const_copy_constructor
                                                    .callable_any(),
                                        ),
                                    ]
                                })
                            })
                        };
                        match blocker {
                            None if copy_is_defaulted => {
                                // The user wrote the signature out, so it
                                // decides which of the two the class has, and
                                // how visible each is - not the bases and
                                // members, which only get to choose for the
                                // implicitly declared one below. But one
                                // written `T(const T&)` over a base or member
                                // copied by `M(M&)` is deleted
                                // ([dcl.fct.def.default]/2).
                                let no_const_copy = is_defaulted(explicit_const)
                                    .then(|| {
                                        lacks_const_copy(&bases_items_found, Caller::Subclass)
                                            .or_else(|| {
                                                lacks_const_copy(
                                                    &fields_items_found,
                                                    Caller::Outside,
                                                )
                                            })
                                    })
                                    .flatten();
                                (
                                    if no_const_copy.is_some() {
                                        SpecialMemberFound::NotPresent
                                    } else {
                                        found_only_if_defaulted(explicit_const)
                                    },
                                    found_only_if_defaulted(explicit_non_const),
                                    no_const_copy,
                                )
                            }
                            None => {
                                // C++ declares the implicit copy constructor
                                // as `T(const T&)` only if every base and
                                // field has one whose parameter is `const B&`
                                // or `const volatile B&`; otherwise it
                                // declares `T(T&)`. Both of those spellings
                                // land in `const_copy_constructor`, since
                                // that slot means "copyable from a const
                                // source" - which is the question this rule
                                // asks.
                                let non_const_dependency = bases_items_found
                                    .iter()
                                    .chain(fields_items_found.iter())
                                    .find(|(_, items_found)| {
                                        !items_found.const_copy_constructor.exists()
                                    })
                                    .map(|(dependency, _)| dependency.clone());
                                match non_const_dependency {
                                    None => (
                                        SpecialMemberFound::Implicit,
                                        SpecialMemberFound::NotPresent,
                                        None,
                                    ),
                                    Some(dependency) => (
                                        SpecialMemberFound::NotPresent,
                                        SpecialMemberFound::Implicit,
                                        Some(
                                            WhyNoSpecialMember::ImplicitCopyConstructorIsNonConst {
                                                dependency,
                                            },
                                        ),
                                    ),
                                }
                            }
                            Some(blocker) => (blocker.found(), blocker.found(), Some(blocker)),
                        }
                    } else {
                        (
                            found_if_user_defined(explicit_const),
                            found_if_user_defined(explicit_non_const),
                            None,
                        )
                    }
                };

                // A specialization is claimed only what is known, so not what
                // one of its constructor templates may take instead.
                let const_copy_constructor = if *specialization
                    && copy_slot_takes_volatile.contains(declarations)
                    && !own_object_templates.leave_a_const_lvalue_to_the_copy(declarations)
                {
                    SpecialMemberFound::Unchecked
                } else {
                    const_copy_constructor
                };

                // If no user-declared move constructors are provided for a class type (struct, class, or union), and all of the following is true:
                // there are no user-declared copy constructors;
                // there are no user-declared copy assignment operators;
                // there are no user-declared move assignment operators;
                // there is no user-declared destructor.
                // then the compiler will declare a move constructor as a non-explicit inline public member of its class with the signature T::T(T&&).
                //
                // A class can have multiple move constructors, e.g. both T::T(const T&&) and T::T(T&&). If some user-defined move constructors are present, the user may still force the generation of the implicitly declared move constructor with the keyword default.
                //
                // The implicitly-declared or defaulted move constructor for class T is defined as deleted if any of the following is true:
                // T has non-static data members that cannot be moved (have deleted, inaccessible, or ambiguous move constructors);
                // T has direct or virtual base class that cannot be moved (has deleted, inaccessible, or ambiguous move constructors);
                // T has direct or virtual base class with a deleted or inaccessible destructor;
                // T is a union-like class and has a variant member with non-trivial move constructor. // we don't support unions anyway
                let move_constructor = {
                    let explicit = find_explicit(ExplicitKind::MoveConstructor);
                    // As with the default constructor, `T(T&&) = default;`
                    // declares it whatever else the class declares; the
                    // implicit one appears only if nothing else does.
                    //
                    // A copy assignment operator withdraws it too, but then
                    // `std::move` selects the copy constructor, so the class
                    // moves exactly where that is callable.
                    let copy_assignment_declared =
                        find_explicit(ExplicitKind::ConstCopyAssignmentOperator).is_some()
                            || find_explicit(ExplicitKind::NonConstCopyAssignmentOperator)
                                .is_some();
                    let have_defaulted = is_defaulted(explicit)
                        || !(explicit.is_some()
                            || find_explicit(ExplicitKind::ConstCopyConstructor).is_some()
                            || find_explicit(ExplicitKind::NonConstCopyConstructor).is_some()
                            || find_explicit(ExplicitKind::MoveAssignmentOperator).is_some()
                            || find_explicit(ExplicitKind::Destructor).is_some());
                    if have_defaulted && !is_defaulted(explicit) && copy_assignment_declared {
                        if const_copy_constructor.is_deleted() || !templates_leave_an_rvalue {
                            (
                                SpecialMemberFound::NotPresent,
                                Some(WhyNoSpecialMember::CopyAssignmentDeclared),
                            )
                        } else {
                            (const_copy_constructor, None)
                        }
                    } else if have_defaulted {
                        let blocker = virtual_base_held_twice
                            .clone()
                            .or_else(|| {
                                first_dependency_lacking(&bases_items_found, |items_found| {
                                    [
                                        (
                                            SpecialMemberKind::Destructor,
                                            items_found.destructor.callable_subclass(),
                                        ),
                                        (
                                            SpecialMemberKind::MoveConstructor,
                                            items_found.move_constructible_in_subclass,
                                        ),
                                    ]
                                })
                            })
                            // A subobject is moved by whatever overload
                            // resolution picks for an xvalue of it
                            // ([class.copy.ctor]/14), and the defaulted move
                            // constructor is deleted only where that is deleted
                            // or inaccessible (/10.2). One which declares no move
                            // constructor is moved by its copy constructor, so
                            // what counts is `move_constructible`, not the move
                            // constructor alone.
                            .or_else(|| {
                                first_dependency_lacking(&fields_items_found, |items_found| {
                                    [(
                                        SpecialMemberKind::MoveConstructor,
                                        items_found.move_constructor.callable_any()
                                            || items_found.move_constructible,
                                    )]
                                })
                            });
                        // One C++ declared and defined as deleted takes no
                        // part in overload resolution ([over.match.funcs]/9),
                        // so `std::move` selects the copy constructor and the
                        // class moves exactly where that is callable.
                        blocker.map_or_else(
                            || (found_as_declared(explicit), None),
                            // One declared `T(const T&&)` is selected ahead of
                            // the copy constructor, whatever it is, and one
                            // taking `const volatile T&` binds to no rvalue.
                            // Where only the blocker's definition is in
                            // doubt, C++ did not delete the constructor.
                            |blocker| match const_move_constructor_here() {
                                _ if !blocker.found().is_deleted() => {
                                    (blocker.found(), Some(blocker))
                                }
                                Some(found) if found.callable_any() => (found, None),
                                // One which is not public may be there after
                                // all, the blocker being only what is known
                                // of the member, and is then selected.
                                None if matches!(
                                    explicit,
                                    None | Some(ExplicitFound::Defaulted(CppVisibility::Public))
                                ) && !const_copy_constructor.is_deleted()
                                    && !copy_slot_takes_volatile.contains(declarations)
                                    && own_object_templates.leave_an_rvalue_to_the_copy(
                                        declarations,
                                        IfUnknown::NotPicked,
                                    ) =>
                                {
                                    (const_copy_constructor, None)
                                }
                                _ => (blocker.found(), Some(blocker)),
                            },
                        )
                    } else {
                        (found_if_user_defined(explicit), None)
                    }
                };
                let (move_constructor, why_no_move_constructor) = move_constructor;
                // `T(const T&&)` binds a `T` less closely than `U &&` does.
                let move_constructor = if *specialization
                    && move_slot_takes_const.contains(declarations)
                    && !own_object_templates
                        .leave_an_rvalue_to_the_copy(declarations, IfUnknown::NotPicked)
                {
                    SpecialMemberFound::Unchecked
                } else {
                    unless_a_template_moves(move_constructor)
                };

                // C++'s definition of a trivial destructor, [class.dtor]: the
                // class declares none of its own - so ours is `Implicit`, which
                // excludes `= default` as well as a user-defined one - and each
                // base and each field of class type has a trivial destructor
                // too. A virtual base is not disqualifying: it makes the
                // default constructor and the copy non-trivial, not the
                // destructor. `bases_items_found` and `fields_items_found` are
                // complete here: the arm above catches the case where a base or
                // field was not understood, and bindgen reports every base
                // including the empty ones it generates no field for.
                //
                // Nothing rests on this answer alone either. Wherever it costs
                // a type its destructor, the generated C++ asserts
                // `std::is_trivially_destructible` for that type, so a class we
                // got wrong fails to build instead of quietly losing its
                // cleanup - see
                // `codegen_cpp::generate_trivial_destructor_assertion`. Note
                // that `generate_pod!`'s existing `IsRelocatable` assertion
                // would *not* have served: cxx lets a user promise that trait
                // by hand, so it says nothing the language guarantees about
                // the destructor.
                // Where the class provides no default constructor, an implicit
                // or `= default` one leaves the answer to the members and
                // bases. A union is no `Api::Struct` here, so neither is a
                // member of one, and an anonymous union member is a type not
                // found. A member whose type did not convert shows nothing
                // about its value.
                let default_initialization = match find_explicit(ExplicitKind::DefaultConstructor) {
                    _ if provides_default_constructor => DefaultInitialization::GivesValue,
                    // A constructor template is deleted or something may constrain it.
                    _ if default_constructor_template.is_some() => {
                        DefaultInitialization::LeavesUnset
                    }
                    None | Some(ExplicitFound::Defaulted(_)) => DefaultInitialization::of_parts(
                        field_info
                            .iter()
                            .chain(unconverted_fields.iter())
                            .map(member_default_initialization)
                            // An unnamed bitfield is no member ([class.bit]/2).
                            .chain(
                                bitfields
                                    .iter()
                                    .filter(|bitfield| bitfield.name.is_some())
                                    .map(|bitfield| {
                                        DefaultInitialization::gives_value_if(
                                            bitfield.has_default_member_initializer,
                                        )
                                    }),
                            )
                            .chain(
                                bases_items_found
                                    .iter()
                                    .map(|(_, items_found)| items_found.default_initialization),
                            ),
                    ),
                    Some(_) => DefaultInitialization::LeavesUnset,
                };
                let destructor_is_trivial = destructor.exists_implicit()
                    && bases_items_found
                        .iter()
                        .chain(fields_items_found.iter())
                        .all(|(_, items_found)| items_found.destructor_is_trivial);

                let constructors_inheritable_from = if has_rvalue_reference_fields
                    || reference_field.is_some()
                    || const_field.is_some()
                    || first_dependency_lacking(&fields_items_found, |items_found| {
                        [
                            (
                                SpecialMemberKind::Destructor,
                                items_found.destructor.callable_any(),
                            ),
                            (
                                SpecialMemberKind::DefaultConstructor,
                                items_found.default_constructor.callable_any(),
                            ),
                        ]
                    })
                    .is_some()
                {
                    Vec::new()
                } else {
                    bases
                        .iter()
                        .enumerate()
                        .filter(|(inherited, _)| {
                            bases_items_found
                                .iter()
                                .enumerate()
                                .all(|(base, (_, items_found))| {
                                    items_found.destructor.callable_subclass()
                                        && (base == *inherited
                                            || items_found.default_constructor.callable_subclass())
                                })
                        })
                        .map(|(_, base)| base.name(BaseNaming::Reported).clone())
                        .collect()
                };
                let items_found = ItemsFound {
                    default_constructor,
                    destructor,
                    const_copy_constructor,
                    non_const_copy_constructor,
                    move_constructor,
                    const_move_constructor: const_move_constructor_here(),
                    const_rvalue_construction: const_rvalue_construction_here(Some(
                        const_copy_constructor,
                    )),
                    move_constructible: move_constructible(
                        Caller::Outside,
                        move_constructor,
                        const_copy_constructor,
                    ),
                    move_constructible_in_subclass: move_constructible(
                        Caller::Subclass,
                        move_constructor,
                        const_copy_constructor,
                    ),
                    moves_or_destroys_deprecated: moves_or_destroys_deprecated(move_constructor),
                    destructor_is_trivial,
                    default_initialization,
                    name: Some(name.clone()),
                    why_no_constructors: WhyNoConstructors {
                        default_constructor: unclaimed(why_no_default_constructor),
                        copy_constructor: unclaimed(why_no_copy_constructor),
                        move_constructor: unclaimed(why_no_move_constructor),
                    },
                    constructors_inheritable_from,
                };
                log::info!("Special member items found for {name:?}: {items_found:?}");
                (items_found, true)
            };
            let (items_found, rules_ran) = items_found;
            // A specialization the rules could not run over leaves a class
            // holding one as it was, with what it does not understand named.
            let found = if *specialization {
                rules_ran.then_some(&mut specializations_found)
            } else {
                Some(&mut all_items_found)
            };
            if let Some(found) = found {
                assert!(
                    found.insert(name.name.clone(), items_found).is_none(),
                    "Duplicate struct: {name:?}"
                );
            }
        }
    }

    // A concrete template instantiation is a class C++ can construct like any
    // other, but none of the rules above can be run over it: bindgen reports
    // the template, never the specialization, so there are no bases, no fields
    // and no explicit declarations for this instantiation at all. Claim the
    // default constructor and let the C++ compiler arbitrate.
    // `instantiable_concrete_types` is the user's word that this is safe, and
    // says why nothing less will do. See google/autocxx#723.
    //
    // That one and the destructor. The copy and move constructors are left
    // out: they become `CopyNew` and `MoveNew` impls, which construct into
    // *Rust* storage, and the Rust side of a concrete type is cxx's zero-sized
    // opaque type, so there is none of the right size. `new()` escapes that
    // only because `generate_constructor_impl` hands back a `UniquePtr` rather
    // than a recipe - see `find_types_with_no_rust_storage`. Recovering the two
    // wants a Rust stand-in of the right size, which nothing measures: bindgen
    // reports no layout for a specialization it never saw.
    //
    // The destructor is not optional, though it looks like it: `UniquePtr`
    // destroys its payload through C++ and needs nothing from Rust, but
    // `moveit`'s `AsMove for UniquePtr<T>` asks only for `MakeCppStorage`,
    // which the allocators above provide, and the `MoveRef` it hands out drops
    // by running Rust's `Drop` and then freeing the C++ storage. With no
    // `impl Drop` that is a safe path which frees the object without
    // destroying it.
    //
    // Deliberately after the loop above, so that a struct with a field or base
    // of one of these types still counts it as a type we don't understand and
    // stays conservative: the claim here is one the user vouched for, not
    // evidence to run another class's rules on.
    //
    // The claim follows what the class template declares, though: one which
    // declares other constructors and no default one, or declares it deleted
    // or not public, gives the instantiation no default constructor anyone
    // may call ([class.default.ctor]/1). What the rules above found for an
    // instantiation held as a member is not read: they claim only what is
    // certain, and this claim is withdrawn only where C++ is certain to have no
    // such constructor. The destructor stays claimed whatever the template declares, for
    // the reason above: a destructor C++ does not allow fails the build of the
    // wrapper destroying it, where a missing `Drop` would compile into a leak
    // of everything the object owns.
    for api in apis.iter() {
        if let Api::ConcreteType {
            name,
            rs_definition,
            cpp_definition,
            ..
        } = api
        {
            if !instantiable_concrete_types.contains(&name.name) {
                continue;
            }
            let mut claimed = claimed_for_instantiable(name);
            // Not a template with a partial or explicit specialization, or an
            // explicit instantiation: this instantiation may be one of those,
            // whose members are its own ([temp.expl.spec]/6, [temp.spec.partial]),
            // so what the template declares is no evidence and the claim stands.
            // Nor one whose special members vary by argument.
            let template = instantiated_template(rs_definition.as_deref(), cpp_definition).filter(
                |template| {
                    !parse_callback_results.is_specialized_template(template)
                        && !parse_callback_results.special_members_vary(template)
                },
            );
            let declared = |kind: ExplicitKind| {
                template.as_ref().and_then(|template| {
                    explicits.get(&ExplicitType {
                        ty: template.clone(),
                        kind,
                    })
                })
            };
            let callable = |found: Option<&ExplicitFound>| match found {
                None => true,
                Some(
                    ExplicitFound::UserDefined(CppVisibility::Public)
                    | ExplicitFound::InstantiatedOnUse(CppVisibility::Public)
                    | ExplicitFound::Defaulted(CppVisibility::Public),
                ) => true,
                Some(_) => false,
            };
            let declares_another_constructor = [
                ExplicitKind::ConstCopyConstructor,
                ExplicitKind::NonConstCopyConstructor,
                ExplicitKind::MoveConstructor,
                ExplicitKind::OtherConstructor,
            ]
            .into_iter()
            .any(|kind| declared(kind).is_some());
            // A constructor template callable with no arguments is a default
            // constructor. Where something may constrain it the claim stands
            // for C++ to check.
            let constructor_template = template
                .as_ref()
                .and_then(|template| default_constructor_templates.get(template));
            let default_constructor = match (
                constructor_template,
                declared(ExplicitKind::DefaultConstructor),
            ) {
                (Some(template), _) => template.found().callable_any(),
                (None, None) => !declares_another_constructor,
                (None, found) => callable(found),
            };
            if !default_constructor {
                claimed.default_constructor = SpecialMemberFound::NotPresent;
            }
            all_items_found.insert(name.name.clone(), claimed);
        }
    }

    all_items_found
}

/// Refuses each function returning a class by value as `const` where C++
/// certainly cannot construct the class from that `const` object: see
/// [`ConvertErrorFromCpp::ConstReturnOfUncopyableClass`]. Anything less
/// certain is left to C++: a class nothing is known of, such as an
/// instantiation, and one in `constructor_templates`, whose templates may
/// take the object.
pub(super) fn refuse_uncopyable_const_returns(
    apis: ApiVec<FnPrePhase1>,
    all_items_found: &HashMap<QualifiedName, ItemsFound>,
    constructor_templates: &HashSet<QualifiedName>,
) -> ApiVec<FnPrePhase1> {
    let typedef_targets = typedef_targets(&apis);
    apis.into_iter()
        .map(|mut api| {
            if let Api::Function { analysis, .. } = &mut api {
                let class =
                    analysis.ret_conversion.as_ref().and_then(|conversion| {
                        match conversion.cxxbridge_type() {
                            Type::Path(p) => Some(resolve_typedefs(
                                &typedef_targets,
                                &QualifiedName::from_type_path(&p),
                            )),
                            _ => None,
                        }
                    });
                if let (true, true, Some(class)) = (
                    analysis.returns_const_value,
                    analysis.ignore_reason.is_ok(),
                    class,
                ) {
                    let uncopyable = !constructor_templates.contains(&class)
                        && all_items_found.get(&class).is_some_and(|found| {
                            found.const_rvalue_construction != ConstRvalueConstruction::MayCompile
                        });
                    if uncopyable {
                        let ctx = match &analysis.kind {
                            FnKind::Method { impl_for, .. } => ErrorContext::new_for_method(
                                impl_for.get_final_ident(),
                                make_ident(&analysis.rust_name),
                            ),
                            _ => ErrorContext::new_for_item(make_ident(&analysis.rust_name)),
                        };
                        analysis.ignore_reason = Err(ConvertErrorWithContext(
                            ConvertErrorFromCpp::ConstReturnOfUncopyableClass(class.to_cpp_name()),
                            Some(ctx),
                        ));
                    }
                }
            }
            api
        })
        .collect()
}

/// The `const` and `volatile` on the object a copy or move constructor takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceQualifiers {
    is_const: bool,
    is_volatile: bool,
}

impl SourceQualifiers {
    /// Whether a reference to this binds a source at least as well as one to
    /// `other` does: C++ ranks the reference whose referent is less qualified
    /// the better ([over.ics.rank]/3.2.6), and ranks two the same where
    /// neither is less qualified.
    const fn binds_at_least_as_well_as(self, other: Self) -> bool {
        (!self.is_const || other.is_const) && (!self.is_volatile || other.is_volatile)
    }

    /// The constructor taking this, spelled for a class `T`.
    fn spelling(self, rvalue: bool) -> String {
        let qualifiers = match (self.is_const, self.is_volatile) {
            (false, false) => "",
            (true, false) => "const ",
            (false, true) => "volatile ",
            (true, true) => "const volatile ",
        };
        let reference = if rvalue { "&&" } else { "&" };
        format!("T({qualifiers}T{reference})")
    }
}

/// The qualifiers on the source of a copy or move constructor, where bindgen
/// wrote it as a reference: `None` for one named through an alias.
///
/// bindgen writes a reference as `__bindgen_marker_Reference<P>`, or
/// `__bindgen_marker_RValueReference<P>`, where `P` is a pointer carrying the
/// constness of the referent; its volatility is on the pointee, Rust having no
/// volatile pointer type. Only the source is asked about: C++ still calls
/// `T(T&&, const int&& = 0)` a move constructor, and reading every parameter
/// would take the trailing one's constness for the source's.
fn source_qualifiers(
    inputs: &syn::punctuated::Punctuated<crate::minisyn::FnArg, syn::token::Comma>,
    rvalue: bool,
) -> Option<SourceQualifiers> {
    // bindgen puts the receiver first and the source immediately after it.
    match inputs.iter().nth(1).map(|input| &input.0) {
        Some(syn::FnArg::Typed(PatType { ty, .. }, ..)) => match ty.as_ref() {
            Type::Path(typ) => unwrap_reference(typ, rvalue).map(|ptr| SourceQualifiers {
                is_const: !ptr_is_mut(&ptr.mutability),
                is_volatile: is_volatile_qualified(&ptr.elem),
            }),
            _ => None,
        },
        _ => None,
    }
}

/// [`source_qualifiers`] for a source named through an alias, from what
/// converting the parameter made of it: `None` where that is `volatile`,
/// which the conversion keeps apart from no other type.
fn converted_source_qualifiers(param_details: &[ArgumentAnalysis]) -> Option<SourceQualifiers> {
    let is_const = match &param_details.get(1)?.passing {
        ParamPassing::Reference(_, ReferenceKind::Const | ReferenceKind::ConstRValue) => true,
        ParamPassing::Reference(_, ReferenceKind::Mutable | ReferenceKind::RValue) => false,
        ParamPassing::Value(_) | ParamPassing::Other(_) => return None,
    };
    Some(SourceQualifiers {
        is_const,
        is_volatile: false,
    })
}

/// What a class's one trait method for a kind of constructor is and what it
/// is handed: see [`refuse_outranked_special_members`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SpecialMemberSlot {
    method: &'static str,
    kind: &'static str,
    /// What the Rust method hands C++ to construct from.
    handed: &'static str,
    rvalue: bool,
}

const fn special_member_slot(kind: &TraitMethodKind) -> Option<SpecialMemberSlot> {
    match kind {
        TraitMethodKind::CopyConstructor => Some(SpecialMemberSlot {
            method: "copy_new",
            kind: "copy",
            handed: "a `const` lvalue of the class",
            rvalue: false,
        }),
        TraitMethodKind::MoveConstructor => Some(SpecialMemberSlot {
            method: "move_new",
            kind: "move",
            handed: "a non-`const` rvalue of the class",
            rvalue: true,
        }),
        _ => None,
    }
}

/// A special member's index among the APIs, with the qualifiers of its
/// source where they are known.
type Candidate = (usize, Option<SourceQualifiers>);

/// The candidate whose source binds better than every other's, as C++
/// overload resolution needs of the one it picks; `None` where there is no
/// such one, or a source is not known.
fn best_source(candidates: &[Candidate]) -> Option<(usize, SourceQualifiers)> {
    candidates.iter().find_map(|(index, qualifiers)| {
        let qualifiers = (*qualifiers)?;
        candidates
            .iter()
            .filter(|(other, _)| other != index)
            .all(|(_, other)| {
                other.is_some_and(|other| {
                    other != qualifiers && qualifiers.binds_at_least_as_well_as(other)
                })
            })
            .then_some((*index, qualifiers))
    })
}

/// Refuses each bound copy or move constructor of a class which C++ would
/// not pick beside another one of the same kind.
///
/// A class gets one `MoveNew` and one `CopyNew`, so where it declares, say,
/// both `T(T&&)` and `T(const T&&)`, both would implement `move_new`. Of the
/// ones Rust can call, the one bound is the one whose source binds what the
/// Rust method hands it best, as C++ overload resolution ranks them; its
/// wrapper names its own source type, so a deleted, private or protected
/// one does not get in the way. Where no single one is better than all the
/// others, as with `T(const T&&)` beside `T(volatile T&&)`, none is bound.
/// Nor is any where autocxx cannot tell their sources apart.
pub(super) fn refuse_outranked_special_members(apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase1> {
    let mut groups: HashMap<(QualifiedName, SpecialMemberSlot), Vec<Candidate>> = HashMap::new();
    for (index, api) in apis.iter().enumerate() {
        if let Api::Function {
            analysis:
                FnAnalysis {
                    kind: FnKind::TraitMethod { impl_for, kind, .. },
                    ignore_reason: Ok(()),
                    externally_callable: true,
                    param_details,
                    ..
                },
            fun,
            ..
        } = api
        {
            if let Some(slot) = special_member_slot(kind) {
                let qualifiers = source_qualifiers(&fun.inputs, slot.rvalue)
                    .or_else(|| converted_source_qualifiers(param_details));
                groups
                    .entry((impl_for.clone(), slot))
                    .or_default()
                    .push((index, qualifiers));
            }
        }
    }
    let mut refusals: HashMap<usize, ConvertErrorFromCpp> = HashMap::new();
    for ((_, slot), candidates) in groups {
        if candidates.len() < 2 {
            continue;
        }
        let chosen = best_source(&candidates);
        let known: Option<Vec<SourceQualifiers>> = candidates
            .iter()
            .map(|(_, qualifiers)| *qualifiers)
            .collect();
        for (index, _) in &candidates {
            let refusal = match (chosen, &known) {
                (Some((chosen, _)), _) if chosen == *index => continue,
                (Some((_, qualifiers)), _) => ConvertErrorFromCpp::OutrankedSpecialMember {
                    method: slot.method,
                    kind: slot.kind,
                    chosen: qualifiers.spelling(slot.rvalue),
                    handed: slot.handed,
                },
                (None, Some(known)) => ConvertErrorFromCpp::AmbiguousSpecialMember {
                    method: slot.method,
                    kind: slot.kind,
                    declared: known
                        .iter()
                        .map(|qualifiers| format!("`{}`", qualifiers.spelling(slot.rvalue)))
                        .join(", "),
                    handed: slot.handed,
                },
                (None, None) => ConvertErrorFromCpp::UnrankedSpecialMember {
                    method: slot.method,
                    kind: slot.kind,
                    handed: slot.handed,
                },
            };
            refusals.insert(*index, refusal);
        }
    }
    apis.into_iter()
        .enumerate()
        .map(|(index, mut api)| {
            if let (
                Some(refusal),
                Api::Function {
                    analysis:
                        FnAnalysis {
                            kind: FnKind::TraitMethod { impl_for, .. },
                            ignore_reason,
                            rust_name,
                            ..
                        },
                    ..
                },
            ) = (refusals.swap_remove(&index), &mut api)
            {
                *ignore_reason = Err(ConvertErrorWithContext(
                    refusal,
                    Some(ErrorContext::new_for_method(
                        impl_for.get_final_ident(),
                        make_ident(rust_name.as_str()),
                    )),
                ));
            }
            api
        })
        .collect()
}

/// Withdraws the special member functions which C++ declares because someone
/// wrote `= default`, but then defines as deleted - a copy constructor on a
/// class with a non-copyable member, say, or a default constructor on one with
/// a `const` member and no initializer for it.
///
/// bindgen reports these to us as declarations like any other, so without this
/// we generate a call to one and C++ refuses it: "call to implicitly-deleted
/// copy constructor". See <https://github.com/google/autocxx/issues/815>.
///
/// [`find_constructors_present`] has already applied the same C++ rules to
/// work out which of these actually exist, so this only has to act on what it
/// concluded.
pub(super) fn discard_deleted_defaulted_members(
    apis: ApiVec<FnPrePhase1>,
    all_items_found: &HashMap<QualifiedName, ItemsFound>,
) -> ApiVec<FnPrePhase1> {
    apis.into_iter()
        .map(|mut api| {
            if let Api::Function { fun, analysis, .. } = &mut api {
                if !matches!(fun.facts.is_deleted, Some(Explicitness::Defaulted))
                    || analysis.ignore_reason.is_err()
                {
                    return api;
                }
                // These are the same kinds `find_explicit_items` recognizes.
                let (found, ctx) = match &analysis.kind {
                    FnKind::Method {
                        impl_for,
                        method_kind: MethodKind::Constructor { is_default: true },
                        ..
                    } => (
                        all_items_found.get(impl_for).map(|i| {
                            (
                                i.default_constructor,
                                i.why_no_constructors.default_constructor.as_ref(),
                            )
                        }),
                        // The user writes `ffi::A::new()`, so leave them a
                        // stub saying where it went.
                        Some(ErrorContext::new_for_method(
                            impl_for.get_final_ident(),
                            make_ident(&analysis.rust_name),
                        )),
                    ),
                    // A copy constructor taking `T&` is bound as an ordinary
                    // constructor, since it can't implement `CopyNew`, and so
                    // gets a name of its own which the user may call.
                    FnKind::Method {
                        impl_for,
                        method_kind: MethodKind::Constructor { is_default: false },
                        ..
                    } if matches!(
                        fun.facts.special_member,
                        Some(SpecialMemberKind::CopyConstructor)
                    ) =>
                    {
                        (
                            all_items_found.get(impl_for).map(|i| {
                                (
                                    i.non_const_copy_constructor,
                                    i.why_no_constructors.copy_constructor.as_ref(),
                                )
                            }),
                            Some(ErrorContext::new_for_method(
                                impl_for.get_final_ident(),
                                make_ident(&analysis.rust_name),
                            )),
                        )
                    }
                    FnKind::TraitMethod { impl_for, kind, .. } => (
                        all_items_found.get(impl_for).and_then(|i| match kind {
                            TraitMethodKind::Destructor => Some((i.destructor, None)),
                            TraitMethodKind::CopyConstructor => Some((
                                i.const_copy_constructor,
                                i.why_no_constructors.copy_constructor.as_ref(),
                            )),
                            TraitMethodKind::MoveConstructor => Some((
                                i.move_constructor,
                                i.why_no_constructors.move_constructor.as_ref(),
                            )),
                            _ => None,
                        }),
                        // Whereas these are trait impls with no name anyone
                        // could have asked for, so a stub would be noise.
                        None,
                    ),
                    _ => (None, None),
                };
                if let Some((SpecialMemberFound::NotPresent | SpecialMemberFound::Unchecked, why)) =
                    found
                {
                    // Beside an instantiation base the rules were never run,
                    // so nothing says C++ deleted it.
                    let err = match why {
                        Some(WhyNoSpecialMember::InstantiationBase(spelled)) => {
                            ConvertErrorFromCpp::DefaultedBesideInstantiationBase(
                                describe_instantiation_bases(spelled),
                            )
                        }
                        Some(WhyNoSpecialMember::VirtualBaseHeldTwiceOnMsvc { base }) => {
                            ConvertErrorFromCpp::DefaultedRejectedByMsvc(base.clone())
                        }
                        Some(WhyNoSpecialMember::DependencyUnchecked { dependency, member }) => {
                            ConvertErrorFromCpp::DefaultedMayNotCompile {
                                dependency: dependency.clone(),
                                member: special_member_to_string(*member),
                            }
                        }
                        _ => ConvertErrorFromCpp::DefaultedButDeleted,
                    };
                    analysis.ignore_reason = Err(ConvertErrorWithContext(err, ctx));
                }
            }
            api
        })
        .collect()
}

/// Whether the bases and members given allow a class's implicit or
/// `= default`ed destructor, which is deleted where a base's destructor is
/// deleted or not accessible from a subclass, or a member's from anywhere
/// ([class.dtor]/7).
fn subobjects_allow_destruction(
    bases: &[(String, ItemsFound)],
    fields: &[(String, ItemsFound)],
) -> bool {
    bases
        .iter()
        .all(|(_, items_found)| items_found.destructor.callable_subclass())
        && fields
            .iter()
            .all(|(_, items_found)| items_found.destructor.callable_any())
}

/// What [`find_explicit_items`] read out of the declarations bindgen gave us.
struct ExplicitItems {
    explicits: HashMap<ExplicitType, ExplicitFound>,
    /// The classes whose declared copy constructor takes a `const volatile
    /// T&`. That is the only source a `volatile` member of the class can be
    /// *copied* from - it cannot be moved from, an lvalue reference to a
    /// volatile type binding to no rvalue - so it is what a class holding one
    /// has to ask about; see where `fields_items_found` acts on `is_volatile`.
    /// What each declared is, as [`note_declared`] records it.
    const_volatile_copy_constructors: HashMap<QualifiedName, Option<ExplicitFound>>,
    /// The classes whose [`ExplicitKind::ConstCopyConstructor`] slot holds
    /// `T(const volatile T&)` alone, which binds to no rvalue. Beside it the
    /// slot holds `T(const T&)`, which C++ picks for every source it binds.
    copy_slot_takes_volatile: HashSet<QualifiedName>,
    /// Each class's declared constructors which take a `const` rvalue of it.
    const_rvalue_constructors: HashMap<QualifiedName, ConstRvalueConstructors>,
    /// The classes whose default constructor has parameters, all of them
    /// with default arguments, so that one argument may be passed to it.
    defaults_taking_arguments: HashSet<QualifiedName>,
    /// The classes which declare a constructor template callable with no
    /// arguments, and no other default constructor.
    default_constructor_templates: HashMap<QualifiedName, DefaultConstructorTemplate>,
    own_object_templates: OwnObjectTemplates,
    /// The classes whose [`ExplicitKind::MoveConstructor`] slot holds
    /// constructors taking a `const` source alone, as `T(const T&&)` does.
    move_slot_takes_const: HashSet<QualifiedName>,
    /// The members declared `[[deprecated]]`.
    deprecated: HashSet<ExplicitType>,
}

/// A constructor template each of whose parameters has a default or is a
/// pack, which makes it a default constructor ([class.default.ctor]/1).
#[derive(Debug, Clone, Copy)]
struct DefaultConstructorTemplate {
    /// What it is declared as. Of more than one, one anyone may call.
    found: ExplicitFound,
    /// Whether something nothing here can evaluate, such as a
    /// `std::enable_if_t`, may take it out of overload resolution, or another
    /// such template may be picked.
    may_be_constrained: bool,
}

impl DefaultConstructorTemplate {
    /// What the class's default constructor is. bindgen generates nothing for
    /// a template, so one anyone may call is wrapped as an implicit one is.
    const fn found(self) -> SpecialMemberFound {
        match self.found {
            ExplicitFound::UserDefined(CppVisibility::Public) => SpecialMemberFound::Implicit,
            ExplicitFound::UserDefined(visibility) => SpecialMemberFound::Explicit(visibility),
            _ => SpecialMemberFound::NotPresent,
        }
    }
}

/// What to answer where whether overload resolution picks a constructor
/// template is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IfUnknown {
    /// That the copy constructor is not picked: only what is known is claimed.
    NotPicked,
    /// That it is, for C++ to check in what is generated.
    LeftToCpp,
}

impl IfUnknown {
    /// A class template instantiation is claimed only what is known, there
    /// being nothing in the header to take a wrong claim back with.
    const fn for_class(is_specialization: bool) -> Self {
        if is_specialization {
            Self::NotPicked
        } else {
            Self::LeftToCpp
        }
    }
}

/// Which constructor templates may take an object of their own class, by
/// class.
///
/// None is a copy or move constructor ([class.copy.ctor]/5), but each is a
/// candidate beside those. C++ prefers the constructor which is no template
/// only where both bind the object equally closely ([over.match.best]/2): for
/// an rvalue `U &&` binds it more closely than `const T&` or `const T&&`, and
/// for a `const` lvalue `const U &` more closely than `const volatile T&`.
#[derive(Debug, Default)]
struct OwnObjectTemplates {
    /// Whether every one taking an rvalue certainly takes it and cannot be
    /// called.
    for_rvalue: HashMap<QualifiedName, bool>,
    /// The classes with one which may take a `const` lvalue.
    for_const_lvalue: HashSet<QualifiedName>,
}

impl OwnObjectTemplates {
    fn note(&mut self, ty: &QualifiedName, member: &MemberFunctionTemplate) {
        let Some(reference) = member.takes_own_object else {
            return;
        };
        self.for_const_lvalue.insert(ty.clone());
        if matches!(reference, OwnObjectReference::Rvalue) {
            // A public one may yet fail to compile for the class itself, and a
            // protected one is there for a derived class.
            let uncallable = !member.may_be_constrained
                && (member.is_deleted || matches!(member.visibility, CppVisibility::Private));
            *self.for_rvalue.entry(ty.clone()).or_insert(true) &= uncallable;
        }
    }

    /// Whether an rvalue of `ty` goes to its `T(const T&)`, or to its
    /// `T(const T&&)`, past the constructor templates.
    fn leave_an_rvalue_to_the_copy(&self, ty: &QualifiedName, unknown: IfUnknown) -> bool {
        self.for_rvalue
            .get(ty)
            .is_none_or(|uncallable| !uncallable && matches!(unknown, IfUnknown::LeftToCpp))
    }

    /// Whether a constructor template of `ty` may take an rvalue of it, and
    /// not only to make C++ refuse it.
    fn may_take_an_rvalue(&self, ty: &QualifiedName) -> bool {
        self.for_rvalue
            .get(ty)
            .is_some_and(|uncallable| !uncallable)
    }

    /// Whether a `const` lvalue of `ty` certainly goes to its
    /// `T(const volatile T&)`.
    fn leave_a_const_lvalue_to_the_copy(&self, ty: &QualifiedName) -> bool {
        !self.for_const_lvalue.contains(ty)
    }
}

/// A class's declared constructors which take a `const` rvalue of it, kept
/// apart from the slots above: those say what C++ picks for another source,
/// or [`ExplicitFound::Multiple`].
#[derive(Debug, Default, Clone, Copy)]
struct ConstRvalueConstructors {
    /// `T(const T&)`. `T(const volatile T&)` binds to no rvalue.
    copy: Option<ExplicitFound>,
    /// `T(const T&&)` or `T(const volatile T&&)`.
    moves: Option<ExplicitFound>,
}

/// Records one more declaration in a slot of [`ConstRvalueConstructors`] or
/// [`ExplicitItems::const_volatile_copy_constructors`].
const fn note_declared(slot: &mut Option<ExplicitFound>, found: ExplicitFound) {
    *slot = Some(if slot.is_some() {
        ExplicitFound::Multiple
    } else {
        found
    });
}

const fn explicit_found(
    explicitness: Option<Explicitness>,
    cpp_vis: CppVisibility,
) -> ExplicitFound {
    match explicitness {
        Some(Explicitness::Deleted) => ExplicitFound::Deleted,
        Some(Explicitness::Defaulted) => ExplicitFound::Defaulted(cpp_vis),
        None => ExplicitFound::UserDefined(cpp_vis),
    }
}

/// Of the copy or move constructors a class declares, the one overload
/// resolution picks for the source C++ hands the slot: a `const` lvalue for
/// [`ExplicitKind::ConstCopyConstructor`], a non-`const` xvalue for
/// [`ExplicitKind::MoveConstructor`]. Deleted and inaccessible ones take part,
/// as C++ checks those only once it has picked ([over.match.funcs]/1).
/// `None` where there is no single best one or a source is not known.
fn picked_declaration(
    declared: &[(ExplicitFound, Option<SourceQualifiers>)],
) -> Option<ExplicitFound> {
    let candidates: Vec<Candidate> = declared
        .iter()
        .enumerate()
        .map(|(index, (_, qualifiers))| (index, *qualifiers))
        .collect();
    let (picked, _) = best_source(&candidates)?;
    declared.get(picked).map(|(found, _)| *found)
}

/// One special member or constructor a class or class template declares.
struct Declaration {
    kind: ExplicitKind,
    found: ExplicitFound,
    is_deprecated: bool,
    /// What a copy or move constructor is handed, where that is known.
    source: Option<SourceQualifiers>,
    /// Whether it has parameters, which a default constructor may where each
    /// has a default argument.
    has_parameters: bool,
}

/// The [`ExplicitItems`] while the declarations are being collected.
#[derive(Default)]
struct Declarations {
    explicits: HashMap<ExplicitType, ExplicitFound>,
    /// Each copy and move constructor declared, with the qualifiers of its
    /// source, for the slots which hold more than one.
    sources: HashMap<ExplicitType, Vec<(ExplicitFound, Option<SourceQualifiers>)>>,
    const_volatile_copy_constructors: HashMap<QualifiedName, Option<ExplicitFound>>,
    const_rvalue_constructors: HashMap<QualifiedName, ConstRvalueConstructors>,
    defaults_taking_arguments: HashSet<QualifiedName>,
    default_constructor_templates: HashMap<QualifiedName, DefaultConstructorTemplate>,
    own_object_templates: OwnObjectTemplates,
    deprecated: HashSet<ExplicitType>,
}

impl Declarations {
    /// Notes the constructor templates of the class or class template `ty`.
    ///
    /// Each counts as a constructor, which is what keeps C++ from declaring a
    /// default one ([class.default.ctor]/1), and never as a copy or move
    /// constructor ([class.copy.ctor]/5).
    fn note_constructor_templates(&mut self, ty: &QualifiedName, results: &ParseCallbackResults) {
        for member in results.member_function_templates(ty) {
            if !matches!(member.kind, BindgenMethodKind::Constructor) {
                continue;
            }
            let found = explicit_found(
                member.is_deleted.then_some(Explicitness::Deleted),
                member.visibility,
            );
            self.own_object_templates.note(ty, member);
            self.note(
                ty,
                &Declaration {
                    kind: ExplicitKind::OtherConstructor,
                    found,
                    is_deprecated: false,
                    source: None,
                    has_parameters: true,
                },
            );
            if member.callable_without_arguments {
                let template = DefaultConstructorTemplate {
                    found,
                    may_be_constrained: member.may_be_constrained,
                };
                self.default_constructor_templates
                    .entry(ty.clone())
                    .and_modify(|declared| {
                        if !declared.found().callable_any() {
                            declared.found = found;
                        }
                        declared.may_be_constrained = true;
                    })
                    .or_insert(template);
            }
        }
    }

    fn note(&mut self, ty: &QualifiedName, declaration: &Declaration) {
        let Declaration {
            kind,
            found,
            is_deprecated,
            source,
            has_parameters,
        } = *declaration;
        let slot = || ExplicitType {
            ty: ty.clone(),
            kind,
        };
        match kind {
            // The slot conflates the two const-qualified spellings, which is
            // right for every rule but one: a `volatile` member can only be
            // copied from a `const volatile T&`, `T(const T&)` binding to no
            // volatile source. Record which spelling it was.
            ExplicitKind::ConstCopyConstructor => {
                if source.is_some_and(|source| source.is_const && source.is_volatile) {
                    note_declared(
                        self.const_volatile_copy_constructors
                            .entry(ty.clone())
                            .or_default(),
                        found,
                    );
                } else {
                    let taking_const = self.const_rvalue_constructors.entry(ty.clone());
                    note_declared(&mut taking_const.or_default().copy, found);
                }
                self.sources
                    .entry(slot())
                    .or_default()
                    .push((found, source));
            }
            // C++ counts `T(const T&&)` as a move constructor like any other,
            // so it stays in the same slot and every rule which asks whether
            // one was declared still sees it. The one question the slot
            // cannot answer is whether the parameter takes a const source,
            // which is what a `const` member of this type has to offer, so
            // record that separately.
            ExplicitKind::MoveConstructor => {
                if source.is_some_and(|source| source.is_const) {
                    let taking_const = self.const_rvalue_constructors.entry(ty.clone());
                    note_declared(&mut taking_const.or_default().moves, found);
                }
                self.sources
                    .entry(slot())
                    .or_default()
                    .push((found, source));
            }
            ExplicitKind::DefaultConstructor if has_parameters => {
                self.defaults_taking_arguments.insert(ty.clone());
            }
            _ => (),
        }
        if is_deprecated {
            self.deprecated.insert(slot());
        }
        match self.explicits.entry(slot()) {
            Entry::Vacant(entry) => {
                entry.insert(found);
            }
            Entry::Occupied(mut entry) => {
                entry.insert(ExplicitFound::Multiple);
            }
        }
    }

    fn finish(self) -> ExplicitItems {
        let Self {
            mut explicits,
            sources,
            const_volatile_copy_constructors,
            const_rvalue_constructors,
            defaults_taking_arguments,
            mut default_constructor_templates,
            own_object_templates,
            deprecated,
        } = self;
        // C++ picks a constructor which is no template ahead of one which is
        // ([over.match.best]/2).
        default_constructor_templates.retain(|ty, _| {
            !explicits.contains_key(&ExplicitType {
                ty: ty.clone(),
                kind: ExplicitKind::DefaultConstructor,
            })
        });
        // A slot holding two declarations reads as the one C++ picks, where it
        // picks one: `T(T&&)` beside `T(const T&&)` is a move constructor, and
        // `T(const T&)` beside `T(const volatile T&)` the copy constructor.
        let copy_slot_takes_volatile: HashSet<QualifiedName> = const_volatile_copy_constructors
            .keys()
            .filter(|ty| {
                sources
                    .get(&ExplicitType {
                        ty: (*ty).clone(),
                        kind: ExplicitKind::ConstCopyConstructor,
                    })
                    .is_some_and(|declared| declared.len() == 1)
            })
            .cloned()
            .collect();
        let move_slot_takes_const = sources
            .iter()
            .filter(|(slot, declared)| {
                matches!(slot.kind, ExplicitKind::MoveConstructor)
                    && !declared
                        .iter()
                        .any(|(_, source)| source.is_some_and(|source| !source.is_const))
            })
            .map(|(slot, _)| slot.ty.clone())
            .collect();
        for (slot, declared) in sources {
            if declared.len() > 1 {
                if let Some(found) = picked_declaration(&declared) {
                    explicits.insert(slot, found);
                }
            }
        }
        ExplicitItems {
            explicits,
            const_volatile_copy_constructors,
            copy_slot_takes_volatile,
            const_rvalue_constructors,
            defaults_taking_arguments,
            default_constructor_templates,
            own_object_templates,
            move_slot_takes_const,
            deprecated,
        }
    }
}

/// Reads what the classes among `apis` declare from their functions, and what
/// `templates` declare from bindgen's report, which generates no function for
/// a class template's members.
fn find_explicit_items(
    apis: &ApiVec<FnPrePhase1>,
    templates: &[QualifiedName],
    results: &ParseCallbackResults,
) -> ExplicitItems {
    let mut declarations = Declarations::default();
    for template in templates {
        for declaration in template_declarations(template, results) {
            declarations.note(template, &declaration);
        }
        declarations.note_constructor_templates(template, results);
    }
    let of_function = |fun: &FuncToConvert, kind, source| Declaration {
        kind,
        found: explicit_found(fun.facts.explicitness_for_callers(), fun.facts.cpp_vis),
        is_deprecated: fun.facts.attributes.is_deprecated(),
        source,
        // The receiver comes first.
        has_parameters: fun.inputs.len() > 1,
    };
    let typedef_targets = typedef_targets(apis);
    for api in apis.iter() {
        match api {
            // An `operator=` taking anything but the class is no special
            // member, and C++'s rules for the others do not ask about it.
            Api::Struct {
                name,
                analysis,
                details,
                ..
            } => {
                // A class template's are read above.
                if analysis.num_generics == 0 {
                    declarations.note_constructor_templates(&name.name, results);
                }
                for operator in &details.assignment_operators {
                    if let Some(kind) =
                        assignment_operator_kind(&operator.inputs, &name.name, |name| {
                            resolve_typedefs(&typedef_targets, name)
                        })
                    {
                        declarations.note(
                            &name.name,
                            &Declaration {
                                kind,
                                found: explicit_found(
                                    operator.facts.explicitness_for_callers(),
                                    operator.facts.cpp_vis,
                                ),
                                is_deprecated: false,
                                source: None,
                                has_parameters: true,
                            },
                        );
                    }
                }
            }
            Api::Function {
                analysis:
                    FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for,
                                method_kind,
                                ..
                            },
                        ..
                    },
                fun,
                ..
            } => match method_kind {
                MethodKind::Constructor { is_default: true } => {
                    Some(ExplicitKind::DefaultConstructor)
                }
                MethodKind::Constructor { is_default: false } => {
                    // `analyze_foreign_fn` sends a copy constructor whose
                    // parameter is not const-qualified - `T(T&)` or
                    // `T(volatile T&)` - down here rather than to
                    // `TraitMethodKind::CopyConstructor`, because neither can
                    // implement `CopyNew`: that copies from a `&self`, and
                    // these want a mutable lvalue. The split is on constness
                    // alone, which is the axis C++ uses too, so the two
                    // const-qualified spellings - `T(const T&)` and
                    // `T(const volatile T&)` - both go the other way and land
                    // in `ExplicitKind::ConstCopyConstructor`.
                    //
                    // C++ still counts all four as copy constructors when
                    // deciding which special members it declares implicitly,
                    // so they mustn't be mistaken for ordinary constructors: a
                    // class whose only copy constructor is `T(T&)` gets
                    // neither an implicit `T(const T&)` nor an implicit
                    // `T(T&&)`.
                    if matches!(
                        fun.facts.special_member,
                        Some(SpecialMemberKind::CopyConstructor)
                    ) {
                        Some(ExplicitKind::NonConstCopyConstructor)
                    } else {
                        Some(ExplicitKind::OtherConstructor)
                    }
                }
                _ => None,
            }
            .map_or((), |explicit_kind| {
                declarations.note(impl_for, &of_function(fun, explicit_kind, None));
            }),
            Api::Function {
                analysis:
                    FnAnalysis {
                        kind: FnKind::TraitMethod { impl_for, kind, .. },
                        ..
                    },
                fun,
                ..
            } => match kind {
                TraitMethodKind::Destructor => Some((ExplicitKind::Destructor, None)),
                // Only the const-qualified copy constructors reach us here:
                // `analyze_foreign_fn` routes the rest to the `FnKind::Method`
                // arm above, which records them as
                // `ExplicitKind::NonConstCopyConstructor`. So this slot means
                // "copyable from a const source", which is exactly what the
                // rule choosing the shape of a containing class's implicit
                // copy constructor asks about.
                // Only the const-qualified copy constructors reach us here:
                // `analyze_foreign_fn` routes the rest to the `FnKind::Method`
                // arm above, which records them as
                // `ExplicitKind::NonConstCopyConstructor`. So this slot means
                // "copyable from a const source", which is exactly what the
                // rule choosing the shape of a containing class's implicit
                // copy constructor asks about.
                TraitMethodKind::CopyConstructor => Some((
                    ExplicitKind::ConstCopyConstructor,
                    source_qualifiers(&fun.inputs, false),
                )),
                TraitMethodKind::MoveConstructor => Some((
                    ExplicitKind::MoveConstructor,
                    source_qualifiers(&fun.inputs, true),
                )),
                _ => None,
            }
            .map_or((), |(explicit_kind, source)| {
                declarations.note(impl_for, &of_function(fun, explicit_kind, source));
            }),
            _ => (),
        }
    }
    declarations.finish()
}

/// Which of the three assignment-operator slots a declared `operator=` of
/// `class` belongs in, or `None` where it is none of them.
///
/// C++ counts an `operator=` as a copy or move assignment operator only where
/// its one parameter is the class itself, by value or by reference, however
/// cv-qualified ([class.copy.assign]); any other is an ordinary member, which
/// decides nothing about the implicit constructors. An rvalue reference makes
/// it a move assignment operator, anything else a copy assignment operator.
/// The copy pair is then split on whether the *source* may be `const`, which
/// is the same axis `analyze_foreign_fn` splits the copy constructors on.
///
/// bindgen puts the receiver first and the source immediately after it, and
/// writes a reference as `__bindgen_marker_Reference<P>` - or
/// `__bindgen_marker_RValueReference<P>` - where `P` is a pointer carrying the
/// constness of the referent. A by-value `T` is filed with the const-qualified
/// form. `resolve` maps a typedef of the class to the class.
fn assignment_operator_kind(
    inputs: &syn::punctuated::Punctuated<crate::minisyn::FnArg, syn::token::Comma>,
    class: &QualifiedName,
    resolve: impl Fn(&QualifiedName) -> QualifiedName,
) -> Option<ExplicitKind> {
    let names_class = |ty: &Type| match strip_qualifier_markers(ty) {
        Type::Path(typ) => resolve(&QualifiedName::from_type_path(typ)) == *class,
        _ => false,
    };
    if inputs.len() != 2 {
        return None;
    }
    let syn::FnArg::Typed(PatType { ty, .. }) = &inputs.iter().nth(1)?.0 else {
        return None;
    };
    let Type::Path(typ) = ty.as_ref() else {
        return None;
    };
    if let Some(ptr) = unwrap_reference(typ, true) {
        return names_class(&ptr.elem).then_some(ExplicitKind::MoveAssignmentOperator);
    }
    if let Some(ptr) = unwrap_reference(typ, false) {
        return names_class(&ptr.elem).then_some(if ptr_is_mut(&ptr.mutability) {
            ExplicitKind::NonConstCopyAssignmentOperator
        } else {
            ExplicitKind::ConstCopyAssignmentOperator
        });
    }
    names_class(ty).then_some(ExplicitKind::ConstCopyAssignmentOperator)
}

/// Returns the information for a given known type.
fn known_type_items_found(constructor_details: &KnownTypeConstructorDetails) -> ItemsFound {
    let exists_public = SpecialMemberFound::Explicit(CppVisibility::Public);
    let exists_public_if = |exists| {
        if exists {
            exists_public
        } else {
            SpecialMemberFound::NotPresent
        }
    };
    let const_copy_constructor = exists_public_if(constructor_details.has_const_copy_constructor);
    let move_constructor = exists_public_if(constructor_details.has_move_constructor);
    ItemsFound {
        constructors_inheritable_from: Vec::new(),
        default_constructor: exists_public,
        destructor: exists_public,
        const_copy_constructor,
        non_const_copy_constructor: SpecialMemberFound::NotPresent,
        move_constructor,
        const_move_constructor: None,
        const_rvalue_construction: if constructor_details.has_const_copy_constructor {
            ConstRvalueConstruction::MayCompile
        } else {
            ConstRvalueConstruction::PicksUncallable
        },
        move_constructible: is_move_constructible(
            Caller::Outside,
            move_constructor,
            false,
            const_copy_constructor.callable_any(),
        ),
        move_constructible_in_subclass: is_move_constructible(
            Caller::Subclass,
            move_constructor,
            false,
            const_copy_constructor.callable_subclass(),
        ),
        moves_or_destroys_deprecated: false,
        destructor_is_trivial: constructor_details.destructor_is_trivial,
        default_initialization: DefaultInitialization::gives_value_if(
            constructor_details.provides_default_constructor,
        ),
        name: None,
        why_no_constructors: WhyNoConstructors::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        assignment_operator_kind, best_source, const_rvalue_construction, picked_declaration,
        ConstRvalueConstruction, ConstRvalueConstructors, ConstRvalueFacts, CppVisibility,
        ExplicitFound, ExplicitKind, SourceQualifiers, SpecialMemberFound,
    };
    use crate::types::QualifiedName;
    use syn::parse_quote;

    /// The parameter list bindgen writes for a member `operator=` whose source
    /// parameter is spelled `source`: the receiver first, then the source.
    macro_rules! inputs {
        ($($source:tt)*) => {
            parse_quote! { this: *mut root::Thing, other: $($source)* }
        };
    }

    /// What `operator=` with these inputs is, declared in `Thing`, where
    /// `Alias` is a typedef of `Thing`.
    fn kind_in_thing(
        inputs: &syn::punctuated::Punctuated<crate::minisyn::FnArg, syn::token::Comma>,
    ) -> Option<ExplicitKind> {
        let thing = QualifiedName::new_from_cpp_name("Thing");
        assignment_operator_kind(inputs, &thing, |name| {
            if name.to_cpp_name() == "Alias" {
                thing.clone()
            } else {
                name.clone()
            }
        })
    }

    #[test]
    fn move_assignment_operator_is_recognised_by_its_rvalue_reference() {
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_RValueReference<*mut root::Thing>)),
            Some(ExplicitKind::MoveAssignmentOperator)
        );
    }

    /// C++ counts `T& operator=(const T&&)` as a move assignment operator like
    /// any other, so the constness of an rvalue source decides nothing.
    #[test]
    fn move_assignment_operator_from_a_const_source_is_still_a_move() {
        assert_eq!(
            kind_in_thing(&inputs!(
                __bindgen_marker_RValueReference<*const root::Thing>
            )),
            Some(ExplicitKind::MoveAssignmentOperator)
        );
    }

    #[test]
    fn copy_assignment_operator_is_split_on_the_source_being_const() {
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_Reference<*const root::Thing>)),
            Some(ExplicitKind::ConstCopyAssignmentOperator)
        );
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_Reference<*mut root::Thing>)),
            Some(ExplicitKind::NonConstCopyAssignmentOperator)
        );
    }

    /// `T& operator=(T)` is a copy assignment operator too, and is filed with
    /// the const-qualified form.
    #[test]
    fn copy_assignment_operator_taking_its_source_by_value() {
        assert_eq!(
            kind_in_thing(&inputs!(root::Thing)),
            Some(ExplicitKind::ConstCopyAssignmentOperator)
        );
    }

    /// A `volatile` source is still the class.
    #[test]
    fn copy_assignment_operator_from_a_volatile_source() {
        assert_eq!(
            kind_in_thing(&inputs!(
                __bindgen_marker_Reference<*const __bindgen_marker_Volatile<root::Thing>>
            )),
            Some(ExplicitKind::ConstCopyAssignmentOperator)
        );
    }

    /// A source spelled through a typedef of the class is the class.
    #[test]
    fn copy_assignment_operator_through_a_typedef() {
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_Reference<*const root::Alias>)),
            Some(ExplicitKind::ConstCopyAssignmentOperator)
        );
    }

    /// An `operator=` from anything but the class is no special member.
    #[test]
    fn assignment_from_another_type_is_no_special_member() {
        assert_eq!(kind_in_thing(&inputs!(u32)), None);
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_Reference<*const root::Other>)),
            None
        );
        assert_eq!(
            kind_in_thing(&inputs!(__bindgen_marker_RValueReference<*mut root::Other>)),
            None
        );
        assert_eq!(kind_in_thing(&inputs!(*const root::Thing)), None);
    }

    const PUBLIC: ExplicitFound = ExplicitFound::UserDefined(CppVisibility::Public);
    const DEFAULTED: ExplicitFound = ExplicitFound::Defaulted(CppVisibility::Public);
    const CALLABLE: SpecialMemberFound = SpecialMemberFound::Implicit;
    const ABSENT: SpecialMemberFound = SpecialMemberFound::NotPresent;

    fn facts(copy: Option<ExplicitFound>, moves: Option<ExplicitFound>) -> ConstRvalueFacts {
        ConstRvalueFacts {
            declared: ConstRvalueConstructors { copy, moves },
            declares_another_copy: false,
            declares_a_move: false,
            takes_nothing_else: true,
            implicit_copy: None,
        }
    }

    #[test]
    fn test_picked_declaration() {
        const fn q(is_const: bool) -> Option<SourceQualifiers> {
            Some(SourceQualifiers {
                is_const,
                is_volatile: false,
            })
        }
        let public = ExplicitFound::UserDefined(CppVisibility::Public);
        // `T(T&&)` beside `T(const T&&)`: the first, whichever is deleted.
        assert!(matches!(
            picked_declaration(&[(ExplicitFound::Deleted, q(true)), (public, q(false))]),
            Some(ExplicitFound::UserDefined(CppVisibility::Public))
        ));
        assert!(matches!(
            picked_declaration(&[(public, q(true)), (ExplicitFound::Deleted, q(false))]),
            Some(ExplicitFound::Deleted)
        ));
        // A source not known picks nothing.
        assert!(picked_declaration(&[(public, None), (public, q(false))]).is_none());
    }

    #[test]
    fn test_best_source() {
        const fn q(is_const: bool, is_volatile: bool) -> SourceQualifiers {
            SourceQualifiers {
                is_const,
                is_volatile,
            }
        }
        let picked = |candidates: &[Option<SourceQualifiers>]| {
            let indexed: Vec<_> = candidates.iter().copied().enumerate().collect();
            best_source(&indexed).map(|(index, _)| index)
        };
        let all = [
            Some(q(true, true)),
            Some(q(false, true)),
            Some(q(true, false)),
            Some(q(false, false)),
        ];
        assert_eq!(picked(&all), Some(3));
        assert_eq!(
            picked(&[Some(q(true, true)), Some(q(true, false))]),
            Some(1)
        );
        assert_eq!(
            picked(&[Some(q(false, true)), Some(q(true, true))]),
            Some(0)
        );
        assert_eq!(picked(&[Some(q(true, false)), Some(q(false, true))]), None);
        assert_eq!(
            picked(&[
                Some(q(true, false)),
                Some(q(false, true)),
                Some(q(true, true))
            ]),
            None
        );
        assert_eq!(picked(&[Some(q(false, false)), None]), None);
        assert_eq!(picked(&[Some(q(true, false))]), Some(0));
    }

    #[test]
    fn test_const_rvalue_construction() {
        use ConstRvalueConstruction::{FindsNone, MayCompile, PicksUncallable};
        let cases = [
            // `T(const T&&)` is chosen over `T(const T&)`.
            (
                facts(Some(PUBLIC), Some(ExplicitFound::Deleted)),
                PicksUncallable,
            ),
            (
                facts(Some(ExplicitFound::Deleted), Some(PUBLIC)),
                MayCompile,
            ),
            (
                facts(
                    None,
                    Some(ExplicitFound::UserDefined(CppVisibility::Private)),
                ),
                PicksUncallable,
            ),
            (facts(Some(ExplicitFound::Deleted), None), PicksUncallable),
            (
                facts(
                    Some(ExplicitFound::Defaulted(CppVisibility::Protected)),
                    None,
                ),
                PicksUncallable,
            ),
            (facts(Some(ExplicitFound::Multiple), None), MayCompile),
            // A public `= default` is what the implicit rules say, if they ran.
            (facts(Some(DEFAULTED), None), MayCompile),
            (
                ConstRvalueFacts {
                    implicit_copy: Some(ABSENT),
                    ..facts(Some(DEFAULTED), None)
                },
                PicksUncallable,
            ),
            (
                ConstRvalueFacts {
                    implicit_copy: Some(CALLABLE),
                    ..facts(Some(DEFAULTED), None)
                },
                MayCompile,
            ),
            // `T(T&)` or `T(const volatile T&)` leaves no `T(const T&)`.
            (
                ConstRvalueFacts {
                    declares_another_copy: true,
                    declares_a_move: true,
                    ..facts(None, None)
                },
                FindsNone,
            ),
            (
                ConstRvalueFacts {
                    declares_another_copy: true,
                    takes_nothing_else: false,
                    ..facts(None, None)
                },
                MayCompile,
            ),
            // A deleted implicit copy constructor may be `T(T&)`, so other
            // constructors decide.
            (
                ConstRvalueFacts {
                    declares_a_move: true,
                    ..facts(None, None)
                },
                FindsNone,
            ),
            (
                ConstRvalueFacts {
                    declares_a_move: true,
                    takes_nothing_else: false,
                    ..facts(None, None)
                },
                MayCompile,
            ),
            (
                ConstRvalueFacts {
                    implicit_copy: Some(ABSENT),
                    ..facts(None, None)
                },
                FindsNone,
            ),
            (
                ConstRvalueFacts {
                    implicit_copy: Some(ABSENT),
                    takes_nothing_else: false,
                    ..facts(None, None)
                },
                MayCompile,
            ),
            (
                ConstRvalueFacts {
                    implicit_copy: Some(CALLABLE),
                    ..facts(None, None)
                },
                MayCompile,
            ),
            (facts(None, None), MayCompile),
        ];
        for (index, (case, expected)) in cases.iter().enumerate() {
            assert_eq!(const_rvalue_construction(case), *expected, "case {index}");
        }
    }
}
