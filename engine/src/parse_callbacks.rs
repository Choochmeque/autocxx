// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{cell::RefCell, fmt::Display, panic::UnwindSafe, rc::Rc};

use crate::attributes::{AttributeFacts, MacroReplacements};
use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::class_graph::ClassGraph;
use crate::conversion::using_index::{
    ClassMembers, DeclaredDataMember, EnumeratorImport, FoundThroughUsing, NamespaceScopeUsing,
    UsingDeclaration, UsingIndex,
};
use crate::conversion::{
    ApiName, ConversionTarget, CppRefQualifier, FunctionFacts, ObjectParameter, SpecialName,
};
use crate::cpp_operators::CppOperator;
use crate::types::{
    is_va_list, make_ident, spelled_without_anonymous_namespaces, strip_bindgen_original_suffix,
    AnonymousNamespaces, Namespace, NamespaceSpellings,
};
use crate::vendored_bindgen::callbacks::Virtualness;
use crate::vendored_bindgen::callbacks::{
    BaseClassInfo, BaseKind, BitfieldAccessorInfo, CallOperatorInfo, ClassKey, ComparisonFunction,
    ComparisonOperator, ComparisonOperatorInfo, ConversionFunctionInfo, DataMemberInfo,
    DeclaredName, DeclaredNameKind, DiscoveredItem, DiscoveredItemId, EnumRepresentation,
    EnumTemplateContext, EnumVariantValue, EnumeratorsThroughUsingInfo, ExceptionSpecification,
    ExceptionSpecifications, Explicitness, FoundThroughNamespaceScopeUsingInfo, InstantiationKind,
    MemberFunctionTemplateInfo, MemberOperator, MemberOverloadSetMemberInfo, MethodKind,
    NamespaceScopeOverloadSetMemberInfo, NamespaceScopeUsingInfo, OverloadSetMemberKind,
    OverloadedOperator, OverloadedOperatorFunction, OverriddenTemplateMember, OwnObjectReference,
    RefQualifier, SpecialMemberKind, SpecializedArgument, StandardFunctor,
    StandardFunctorSpecializationInfo, StaticDataMemberInfo, TemplateMemberFunctionInfo,
    TemplateStaticDataMemberInfo, TypeLayout, UngeneratedOverloadedOperator, UsingDeclarationInfo,
    Visibility,
};
use crate::vendored_bindgen::callbacks::{CppLinkage, CppTypeFacts, LinkageFacts};
use crate::vendored_bindgen::callbacks::{
    ItemInfo, ItemKind, NamespaceTemplateKind, ParseCallbacks, SourceLocation, Token, TokenKind,
    UncheckedUse,
};
use crate::{
    conversion::{CppEffectiveName, CppName, CppType, Style},
    types::QualifiedName,
    RebuildDependencyRecorder,
};
use indexmap::IndexMap as HashMap;
use indexmap::IndexSet as HashSet;
use quote::quote;

/// Newtype wrapper for a C++ "original name"; that is, an annotation
/// derived from bindgen that this is the original name of the C++ item.
///
/// Keeping this apart from the Rust and `cxx::bridge` names is only worth
/// anything if a Rust identifier cannot become a C++ name without something
/// saying why it may, so each constructor here is named for where its string
/// comes from.
///
/// The usual source is bindgen's original-name callback
/// ([`AutocxxParseCallbacks::denote_cpp_name`], the only place a bare string
/// reaches the tuple field), and it is a thorough one: bindgen reports a name
/// for every function it emits, whether or not the identifier it chose
/// differs, and for every struct, union, enum and typedef unless that item or
/// one enclosing it is anonymous. The rest are autocxx's own names, for items
/// bindgen did not report: one minted for C++
/// ([`Self::from_final_item_of_generated_cpp_name`]), the name of a function
/// autocxx synthesized, which has no C++ original
/// ([`Self::from_function_without_a_reported_cpp_name`]), and the type name a
/// synthesized constructor has to be recognisable by
/// ([`Self::from_type_name_for_constructor`], which is not a C++ spelling at
/// all and says so). A general "wrap this string" constructor is deliberately
/// absent: there is no honest thing to call one.
#[derive(PartialEq, PartialOrd, Eq, Hash, Clone, Debug)]
pub struct CppOriginalName(String);

/// The C++ name of every call operator.
pub const CALL_OPERATOR: &str = "operator()";

/// What bindgen reported of an `operator=`.
#[derive(Debug, Clone, Copy)]
pub struct AssignmentOperatorFacts {
    pub(crate) explicitness: Option<Explicitness>,
    pub(crate) visibility: Visibility,
    pub(crate) is_virtual: bool,
    pub(crate) ref_qualifier: Option<RefQualifier>,
    pub(crate) is_consteval: bool,
    pub(crate) is_volatile: bool,
    pub(crate) exception_specification: ExceptionSpecification,
    pub(crate) explicit_object: bool,
}

impl AssignmentOperatorFacts {
    /// As a declaration's facts. Its virtualness says only whether it is
    /// virtual, which is all an `operator=`'s readers ask.
    pub(crate) fn function_facts(self, calling_convention: CallingConvention) -> FunctionFacts {
        FunctionFacts {
            virtualness: self.is_virtual.then_some(Virtualness::Virtual),
            cpp_vis: self.visibility,
            is_deleted: self.explicitness,
            object: ObjectParameter {
                ref_qualifier: self
                    .ref_qualifier
                    .map(CppRefQualifier::from)
                    .unwrap_or_default(),
                is_volatile: self.is_volatile,
                explicit_object: self.explicit_object,
            },
            exception_specification: self.exception_specification,
            is_consteval: self.is_consteval,
            calling_convention,
            ..FunctionFacts::default()
        }
    }
}

/// The C++ name of every assignment operator.
pub const ASSIGNMENT_OPERATOR: &str = "operator=";

/// The Rust name of the method an `operator=` is bound as, numbered where a
/// class declares several.
pub const ASSIGNMENT_RUST_NAME: &str = "operator_assign";

/// How C++ names a comparison operator.
pub const fn comparison_operator_cpp_name(operator: ComparisonOperator) -> &'static str {
    match operator {
        ComparisonOperator::Equal => "operator==",
        ComparisonOperator::NotEqual => "operator!=",
        ComparisonOperator::Less => "operator<",
        ComparisonOperator::Greater => "operator>",
        ComparisonOperator::LessEqual => "operator<=",
        ComparisonOperator::GreaterEqual => "operator>=",
        ComparisonOperator::ThreeWay => "operator<=>",
    }
}

impl Display for CppOriginalName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl CppOriginalName {
    pub(crate) fn is_nested(&self) -> bool {
        self.0.contains("::")
    }

    /// The C++ name of an item autocxx names for C++ itself: a subclass's peer
    /// class, or the `_super` helper declared on one. autocxx holds such names
    /// in a [`QualifiedName`] because that is how it holds every name it
    /// generates, and the final segment is the part C++ sees - the namespace
    /// travels separately, in the `ApiName` this ends up in.
    pub(crate) fn from_final_item_of_generated_cpp_name(name: &QualifiedName) -> Self {
        Self(name.get_final_item().to_string())
    }

    pub(crate) fn to_qualified_name(&self) -> QualifiedName {
        QualifiedName::new_from_cpp_name(&self.0)
    }

    pub(crate) fn to_effective_name(&self) -> CppEffectiveName {
        CppEffectiveName(self.0.clone())
    }

    /// This is the main output of this type; it's fed into a mapping
    /// from <weird bindgen name format> to
    /// <sensible namespace::outer::inner format>; this contributes "inner".
    pub(crate) fn for_original_name_map(&self) -> &str {
        &self.0
    }

    /// The C++ scope this name is written inside, for a name which is written
    /// inside one: `Outer` for `Outer::Inner`. bindgen reports a nested item's
    /// name qualified this way, so this is what says which class such an item
    /// is a member of.
    pub(crate) fn enclosing_cpp_scope(&self) -> Option<&str> {
        self.0.rsplit_once("::").map(|(prefix, _)| prefix)
    }

    /// The name by which a synthesized constructor is recognised as one.
    ///
    /// `analyze_foreign_fn` asks bindgen which methods are constructors and
    /// falls back to the name for the functions bindgen never classified, which
    /// is what a synthesized one is. That fallback wants a name beginning with
    /// the name of the type constructed, so `synthesize_special_member` has to
    /// hand it one - which means the very string that check compares
    /// against: the C++ final segment for a nested type, and otherwise the
    /// identifier bindgen emitted for the type, which for a type C++ calls
    /// `type` is `type_`. This is therefore a Rust-side name as often as not,
    /// and nothing spells C++ from it: a constructor always gets a C++
    /// wrapper, whose `PlacementNew` body names the type from its
    /// `QualifiedName`, and needing that wrapper is also what suppresses the
    /// `#[cxx_name]` this would otherwise produce.
    pub(crate) const fn from_type_name_for_constructor(name: String) -> Self {
        Self(name)
    }

    /// The C++ name `name`, as bindgen would report it, for tests.
    #[cfg(test)]
    pub(crate) fn from_reported(name: &str) -> Self {
        Self(name.to_string())
    }

    /// The C++ name of a data member, which is what autocxx names the accessor
    /// it synthesizes for that member after. bindgen reports the member's own
    /// spelling through `denote_data_member`, so this is a C++ name in the
    /// same sense every other one here is; what makes it worth its own
    /// constructor is that it names a member rather than the function which
    /// arrives under it.
    pub(crate) fn from_data_member_name(name: &str) -> Self {
        Self(name.to_string())
    }

    /// The name of the setter autocxx synthesizes for a data member, which C++
    /// calls nothing: the shim assigns the member itself. It is what the Rust
    /// method is named after, `set_` and the member's C++ name.
    pub(crate) fn of_data_member_setter(member: &str) -> Self {
        Self(crate::conversion::generated_names::field_setter(member))
    }

    /// The C++ name of a member function of a class template, which bindgen
    /// reports through `denote_template_member_function` and generates no
    /// function for. It is the member's own spelling once the rename
    /// `generated_name_override` asks for has come off, so it is a C++ name in
    /// the same sense every other one here is; what makes it worth its own
    /// constructor is that there is no function under it for the usual
    /// `denote_cpp_name` route to have named. A destructor's reported name is
    /// not a spelling - bindgen trades the `~` for a suffix - and none is
    /// passed here, the caller binding no destructor. Nor is an operator's:
    /// see [`TemplateMemberFunction::operator`].
    pub(crate) fn from_template_member_function_name(name: &str) -> Self {
        Self(name.to_string())
    }

    /// The name autocxx gives a member it generates for a `std::function`,
    /// which C++ calls nothing: the shim spells the operation itself.
    pub(crate) fn from_function_value_member(name: &str) -> Self {
        Self(name.to_string())
    }

    /// The C++ name of a member function template, which bindgen reports
    /// through `denote_member_function_template` and generates no function
    /// for. Its own spelling, with no rename to take off: bindgen makes no item
    /// for such a member, so `generated_name_override` was never asked about
    /// it.
    pub(crate) fn from_member_function_template_name(name: &str) -> Self {
        Self(name.to_string())
    }

    /// The C++ name of a variable whose Rust name is not that name: one
    /// named after a keyword, which bindgen escapes.
    pub(crate) fn of_variable(name: &str) -> Self {
        Self(name.to_string())
    }

    /// `operator()`, the C++ name of a call operator. bindgen reports one under
    /// the identifier it generated the method under, `operator_call`, so this
    /// is what says which C++ declaration such a method is. It is no
    /// identifier, so it goes into messages, docs and directive matching and
    /// never becomes the name an API is known by.
    pub(crate) fn of_call_operator() -> Self {
        Self(CALL_OPERATOR.to_string())
    }

    /// The C++ name of a comparison or another overloaded operator,
    /// `operator==`, `operator+` and the like. bindgen reports one under the
    /// identifier it generated it under, as [`Self::of_call_operator`] says
    /// of a call operator.
    pub(crate) fn of_operator(operator: CppOperator) -> Self {
        Self(operator.cpp_name().to_string())
    }

    /// The name of the method autocxx synthesizes for an `operator=`, which
    /// is no C++ name: the shim spells the assignment itself.
    pub(crate) fn of_assignment() -> Self {
        Self(ASSIGNMENT_RUST_NAME.to_string())
    }

    /// Work out what to call a Rust-side API given a C++-side name.
    pub(crate) fn to_string_for_rust_name(&self) -> String {
        self.0.clone()
    }

    /// Return the string inside for validation purposes.
    pub(crate) fn for_validation(&self) -> &str {
        &self.0
    }

    /// Used for diagnostics early in function analysis before we establish
    /// the correct naming.
    pub(crate) const fn diagnostic_display_name(&self) -> &String {
        &self.0
    }

    /// The C++ name of a function for which bindgen reported none, which is
    /// the name autocxx knows it by.
    ///
    /// bindgen's function codegen passes an original name to
    /// [`ParseCallbacks::denote_cpp_name`] unconditionally, so a function with
    /// none is one bindgen never saw: across the whole integration suite every
    /// such function is `Provenance::SynthesizedOther` - a cast, an allocator
    /// or a special member autocxx filled in - and no such function has a C++
    /// original for this to be wrong about. Nothing spells C++ out of it for
    /// one of them either; the call site in `analyze_foreign_fn` says why, and
    /// says what the other route here, through `conversion_tests`, is.
    ///
    /// The assertion is what the newtype can still check: a C++ name may be
    /// qualified, as [`Self::is_nested`] tests for, and a name from the Rust
    /// side never is. A qualified one arriving here would mean a C++ spelling
    /// had been fabricated somewhere rather than reported.
    pub(crate) fn from_function_without_a_reported_cpp_name(name: &str) -> Self {
        debug_assert!(
            !name.contains("::"),
            "`{name}` is qualified, so it is a C++ spelling from somewhere and not a name autocxx gave a function of its own"
        );
        Self(name.to_string())
    }

    /// Determines whether we need to generate a `cxxbridge::name` attribute
    pub(crate) fn does_not_match_cxxbridge_name(
        &self,
        cxxbridge_name: &crate::minisyn::Ident,
    ) -> bool {
        cxxbridge_name.0 != self.0
    }

    pub(crate) fn generate_cxxbridge_name_attribute(&self) -> proc_macro2::TokenStream {
        let cpp_call_name = &self.to_string_for_rust_name();
        quote!(
            #[cxx_name = #cpp_call_name]
        )
    }
}

/// Where a class or enum which bindgen names as if it were declared outside
/// any template is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateMembership {
    /// A class in a class template specialization: `W<int>::Node`.
    ClassInSpecialization,
    /// An enum in a class template specialization: `W<int>::E`.
    EnumInSpecialization,
    /// An enum in a class template itself, which names no type until a
    /// specialization is named: the `E` of `template <class T> struct W`.
    EnumInClassTemplate,
}

/// How many template parameters a C++ alias template declared, and how many of
/// them are template *type* parameters. They differ when C++ declared a
/// non-type or template template parameter: bindgen represents neither, and
/// emits the alias as a plain typedef, which has lost the parameters that
/// naming the alias in C++ still requires.
#[derive(Debug, Clone, Copy)]
pub struct AliasTemplateParams {
    pub(crate) declared: usize,
    pub(crate) type_params: usize,
}

/// One C++ data member of a struct or union, as bindgen reported it.
///
/// bindgen reports every member, including the ones it generates no field of
/// their own type for: a run of bitfields shares one allocation unit, and each
/// member of it survives only as accessors over that unit. So this is the only
/// channel which says anything at all about a bitfield's own type.
#[derive(Debug, Clone)]
pub struct DataMember {
    /// The name of the Rust field bindgen generates for the member, or of the
    /// accessors where it is a bitfield. `None` for an unnamed bitfield.
    pub(crate) name: Option<String>,
    /// The member's name as C++ spells it. Differs from `name` where the C++
    /// name is not a Rust identifier, so this is the one to write into
    /// generated C++. `None` for an unnamed bitfield.
    pub(crate) cpp_name: Option<String>,
    /// Whether C++ declared the member `public`, which is what decides whether
    /// generated code outside the class may name it.
    pub(crate) is_public: bool,
    /// Whether C++ declared the member's own type `const`.
    pub(crate) is_const: bool,
    /// Whether C++ declared the member's own type `volatile`. For a bitfield
    /// this is the only thing which says so: there is no field of the member's
    /// own type for bindgen's marker to land on.
    pub(crate) is_volatile: bool,
    /// Whether the member is a bitfield, and so has no field of its own in the
    /// struct bindgen emitted.
    pub(crate) is_bitfield: bool,
    /// Whether the member has a default member initializer. A member whose
    /// initializer bindgen could not see counts as having none, which is the
    /// direction that costs a `new()` rather than one which C++ deletes.
    pub(crate) has_default_member_initializer: bool,
    /// The qualified name of the class template the member's type is a
    /// specialization of, through aliases, cv-qualifiers and arrays.
    pub(crate) instantiated_template: Option<String>,
    /// Where the definition of that specialization comes from; `None` where
    /// `instantiated_template` is.
    pub(crate) instantiation: Option<InstantiationKind>,
    /// Where clang placed the member, in bits from the start of the class;
    /// for a bitfield, its own first bit. `None` where clang gave no offset.
    pub(crate) offset_bits: Option<usize>,
}

/// How the accessors bindgen generated for one bitfield read it.
#[derive(Debug, Clone)]
pub struct BitfieldAccessor {
    /// The member as C++ spells it.
    pub(crate) cpp_name: String,
    /// The field holding the allocation unit the accessors read from.
    pub(crate) unit_field: String,
    /// The first bit they read, counted from the start of the unit.
    pub(crate) offset_into_unit: usize,
    /// How many bits they read.
    pub(crate) width: u32,
    /// Whether the getter sign-extends what it reads.
    pub(crate) sign_extends: bool,
    /// The size in bytes of the type the getter returns.
    pub(crate) value_size: usize,
}

/// A static data member, which bindgen generates beside its class under a name
/// joining the two.
#[derive(Debug, Clone)]
pub struct StaticDataMember {
    /// The class the member belongs to.
    pub(crate) class: QualifiedName,
    /// The member's name as C++ spells it, without its class.
    pub(crate) cpp_name: String,
    /// Whether C++ declared the member `public`.
    pub(crate) is_public: bool,
    /// Whether C++ declared the member's own type `const`.
    pub(crate) is_const: bool,
    /// Whether C++ declared the member `thread_local`.
    pub(crate) is_thread_local: bool,
}

/// A static data member of a class template, which bindgen generates nothing
/// for.
#[derive(Debug, Clone)]
pub struct TemplateStaticDataMember {
    /// The member's name as C++ spells it, without its class.
    pub(crate) cpp_name: String,
    /// Whether C++ declared the member `public`.
    pub(crate) is_public: bool,
    /// Whether C++ declared the member's own type `const`.
    pub(crate) is_const: bool,
    /// Whether C++ declared the member `thread_local`.
    pub(crate) is_thread_local: bool,
    /// The type its static would be declared with, as bindgen writes it;
    /// `None` where that differs between instantiations.
    pub(crate) ty: Option<syn::Type>,
}

/// What bindgen reported about a static data member of a class template.
#[derive(Debug, Clone)]
struct ReportedTemplateStaticDataMember {
    id: DiscoveredItemId,
    cpp_name: String,
    is_public: bool,
    is_const: bool,
    ty: Option<syn::Type>,
}

/// What bindgen reported about a using-declaration of an enumerator or a
/// using-enum-declaration written in a class.
#[derive(Debug, Clone)]
struct ReportedEnumerators {
    enumeration: Option<DiscoveredItemId>,
    enumerator: Option<String>,
    enumerators: Vec<String>,
    written: Option<String>,
    visibility: Visibility,
}

/// What bindgen reported about a static data member, by the class's id.
#[derive(Debug, Clone)]
struct ReportedStaticDataMember {
    class: DiscoveredItemId,
    final_name: String,
    cpp_name: String,
    is_public: bool,
    is_const: bool,
}

/// One member function of a class template, as bindgen reported it.
///
/// bindgen generates nothing for these - there is no monomorphization to
/// generate - so this is the only thing which says a class template has any
/// member functions at all, and the only place their signatures are to be had.
#[derive(Debug, Clone)]
pub struct TemplateMemberFunction {
    /// The name bindgen would have generated the function under: the C++ name
    /// with a destructor's `~` traded for a `_destructor` suffix, and with the
    /// rename `generated_name_override` asks for taken off again. An
    /// operator's is an identifier of bindgen's own, which an ordinary member
    /// may also be declared under: see [`Self::operator`].
    pub(crate) name: String,
    /// Which operator the member is, where it is one `name` does not spell.
    pub(crate) operator: Option<TemplateMemberOperator>,
    /// What kind of member function C++ declared.
    pub(crate) kind: MethodKind,
    /// Whether C++ declared the member `const`, which is what says how a
    /// receiver has to be taken to call it.
    pub(crate) is_const: bool,
    pub(crate) visibility: Visibility,
    /// Which special member this is, where it is one.
    pub(crate) special_member: Option<SpecialMemberKind>,
    /// Whether C++ wrote `= delete` or `= default` on the member.
    pub(crate) explicitness: Option<Explicitness>,
    /// What C++ wrote on the member.
    pub(crate) attributes: AttributeFacts,
    /// The ref-qualifier C++ declared the member with. Not recoverable any
    /// other way for one of these: autocxx reads a member's ref-qualifier out
    /// of the mangled name bindgen puts in a `#[link_name]`, and bindgen
    /// generates no function for a class template's member to carry one.
    pub(crate) ref_qualifier: RefQualifier,
    /// Whether the member takes a C++23 explicit object parameter, which is
    /// then the first of the signature's arguments.
    pub(crate) explicit_object: bool,
    /// Whether C++ declared the member `consteval`.
    pub(crate) is_consteval: bool,
    /// Whether C++ declared the member `volatile`.
    pub(crate) is_volatile: bool,
    /// The signature, for a member whose signature names none of the
    /// template's parameters. `None` where it names one: there is then no Rust
    /// anyone outside the template can write for it, because the parameter has
    /// no meaning there and bindgen has no instantiation to substitute.
    pub(crate) signature: Option<TemplateMemberSignature>,
    /// How many trailing parameters C++ gives default arguments.
    pub(crate) defaulted_parameters: usize,
    /// The C++ name of each parameter, `None` where it has none, without the
    /// receiver.
    pub(crate) parameter_names: Vec<Option<String>>,
    /// The member's Unified Symbol Resolution, where libclang gives one: what
    /// [`ParseCallbackResults::overridden_template_members`] names it by.
    pub(crate) usr: Option<String>,
    /// The calling convention the member is declared with.
    pub(crate) calling_convention: CallingConvention,
}

/// Which operator a class template's member is, where bindgen reports it
/// under an identifier of its own because the C++ name is no identifier.
#[derive(Debug, Clone)]
pub enum TemplateMemberOperator {
    Call,
    Comparison(ComparisonOperator),
    Overloaded(OverloadedOperator),
    Conversion {
        /// The target type as the declaration wrote it, qualified, as libclang
        /// spells it; `None` where it gave none.
        target_type: Option<String>,
        /// The target type with every typedef and alias resolved, as libclang
        /// spells it; `None` where it gave none.
        canonical_target_type: Option<String>,
    },
}

impl TemplateMemberOperator {
    fn from_reported(operator: MemberOperator<'_>) -> Self {
        match operator {
            MemberOperator::Call => Self::Call,
            MemberOperator::Comparison(operator) => Self::Comparison(operator),
            MemberOperator::Overloaded(operator) => Self::Overloaded(operator),
            MemberOperator::Conversion {
                target_type,
                canonical_target_type,
            } => Self::Conversion {
                target_type: target_type.map(str::to_string),
                canonical_target_type: canonical_target_type.map(str::to_string),
            },
        }
    }
}

/// The signature of a class template's member function, as bindgen would have
/// rendered it. The receiver is not among the arguments - see
/// [`TemplateMemberFunction::is_const`].
#[derive(Debug, Clone)]
pub struct TemplateMemberSignature {
    /// Each parameter as bindgen writes one in the `extern "C"` block it
    /// generates for a member it can generate: `arg1: *const root::Foo`.
    pub(crate) arguments: Vec<String>,
    /// The return type, or `None` where C++ returns `void`.
    pub(crate) return_type: Option<String>,
    pub(crate) is_variadic: bool,
}

/// One member function template of a class, as bindgen reported it.
///
/// A different thing from a [`TemplateMemberFunction`], which is an ordinary
/// member of a class *template*: this is a member which is itself a template,
/// and it can be declared by any class at all. bindgen does not parse one as a
/// member of its class, so this is the only thing which says such a member
/// exists.
///
/// There is no signature. bindgen reports that the member exists and what C++
/// declared it as; a member function template's signature may name the member's
/// own template parameters, which nothing outside it can write, and rendering
/// only the ones which do not would be a feature of its own.
#[derive(Debug, Clone)]
pub struct MemberFunctionTemplate {
    /// The member's name, as C++ spells it. No rename has to come off this one:
    /// bindgen makes no item for such a member, so `generated_name_override`
    /// was never asked about it.
    pub(crate) name: String,
    /// Which kind of member function the template declares. Never a destructor
    /// and never virtual: C++ allows neither.
    pub(crate) kind: MethodKind,
    pub(crate) visibility: Visibility,
    /// How many template parameters the member declares of its own. Not how
    /// many a caller must write: deduction and default template arguments may
    /// supply them. A parameter pack counts as the one parameter C++ declared
    /// it as.
    pub(crate) template_parameters: usize,
    pub(crate) is_deleted: bool,
    /// Whether a call may pass no arguments and name no template ones.
    pub(crate) callable_without_arguments: bool,
    /// How a constructor template may bind an object of its own class.
    pub(crate) takes_own_object: Option<OwnObjectReference>,
    /// Whether something, such as a `std::enable_if_t`, may still take the
    /// template out of overload resolution for either of those calls.
    pub(crate) may_be_constrained: bool,
}

/// One conversion function of a class, as bindgen reported it.
///
/// A public one bindgen generated a method for is bound as that method; the
/// report is what tells the method apart from the others and names it. For the
/// rest, this is the only thing which says such a member exists, and what a
/// note about it stands on.
#[derive(Debug, Clone)]
pub struct ConversionFunction {
    /// What the function converts to, as libclang spells the type the
    /// declaration wrote: a C++ spelling, used for names and messages and
    /// never written into generated C++.
    pub(crate) target_type: String,
    pub(crate) visibility: Visibility,
    /// Whether bindgen made a method of it. Whether the method then reached
    /// the generated output is for the caller to find out.
    pub(crate) generated: bool,
}

/// One call operator of a class, as bindgen reported it.
///
/// A public one bindgen generated a method for is bound as that method. For
/// the rest, this is the only thing which says a class is callable, and what a
/// note about it stands on.
#[derive(Debug, Clone)]
pub struct CallOperator {
    /// How many parameters C++ declared, which is what tells one overload of
    /// `operator()` from another. Not how many a call must pass: a parameter
    /// may have a default argument.
    pub(crate) parameters: usize,
    pub(crate) visibility: Visibility,
    /// Whether bindgen made a method of it. Whether the method then reached
    /// the generated output is for the caller to find out.
    pub(crate) generated: bool,
}

/// A name and the module it is filed in: the nearest module enclosing the
/// item which is not an anonymous namespace, where C++ finds the name.
#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct NameAndParent {
    parent: DiscoveredItemId,
    name: String,
}

/// Where an item is filed: [`NameAndParent::parent`], and the anonymous
/// namespaces between that module and the item, outermost first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Placement {
    parent: DiscoveredItemId,
    through: Vec<DiscoveredItemId>,
}

/// What is filed under one [`NameAndParent`], each entry with the anonymous
/// namespaces it was declared through. One name in one scope has several
/// entries where anonymous namespaces and the scope itself declare it.
#[derive(Debug, Clone)]
struct Filed<T>(Vec<(Vec<DiscoveredItemId>, T)>);

impl<T> Default for Filed<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Filed<T> {
    fn push(&mut self, through: Vec<DiscoveredItemId>, value: T) {
        self.0.push((through, value));
    }

    /// The entry declared through exactly `through`, the last filed where
    /// there are several. A name spelled with no anonymous namespace also
    /// finds the only entry there is; where there are several, none of which
    /// the scope declares itself, C++ finds none of them.
    fn find(&self, through: &[DiscoveredItemId]) -> Option<&T> {
        let only = match self.0.as_slice() {
            [(_, only)] if through.is_empty() => Some(only),
            _ => None,
        };
        self.exactly(through).pop().or(only)
    }

    /// The entries declared through exactly `through`, in the order filed.
    fn exactly(&self, through: &[DiscoveredItemId]) -> Vec<&T> {
        self.0
            .iter()
            .filter(|(filed, _)| filed == through)
            .map(|(_, value)| value)
            .collect()
    }
}

/// File `value` under `key`, declared through `through`.
fn file<T>(
    map: &mut HashMap<NameAndParent, Filed<T>>,
    key: NameAndParent,
    through: Vec<DiscoveredItemId>,
    value: T,
) {
    map.entry(key).or_default().push(through, value);
}

/// What C++ says of a variable at namespace scope.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct VariableFacts {
    pub(crate) is_thread_local: bool,
    pub(crate) is_initialized: bool,
    pub(crate) linkage: Option<CppLinkage>,
    /// Whether its symbol has hidden visibility and the translation unit does
    /// not define it.
    pub(crate) hidden_elsewhere: bool,
}

/// Which sort of item a name is indexed for. C++ lets a function share its
/// name with a type in one scope, and bindgen's flattening of `Outer::Inner`
/// to `Outer_Inner` lets a nested type meet a function C++ kept apart from
/// it, so each sort answers lookups for its own facts only.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum NameKind {
    Type,
    Function,
    Namespace,
}

/// A name bindgen reported, with the sort of item it names.
#[derive(Debug, Clone)]
struct ReportedName {
    kind: NameKind,
    name: String,
}

/// The key of [`ParseCallbackResults`]'s index.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct IndexKey {
    kind: NameKind,
    name: NameAndParent,
}

/// The name of one item, filed as [`NameAndParent`] files it, and where.
struct Filing {
    key: NameAndParent,
    through: Vec<DiscoveredItemId>,
}

/// The base classes bindgen reported for one type.
#[derive(Debug, Default, Clone)]
pub struct BaseClasses {
    /// The bases whose identifier resolved to a name autocxx knows.
    pub(crate) named: Vec<BaseClass>,
    /// Whether any base did not. bindgen reports a base by the identifier of
    /// the item its type resolves to, and it announces no such item for a
    /// template instantiation, so `struct D : Base<int>` names nothing here.
    /// It is a base all the same, and a class with one is a class whose
    /// ancestry autocxx does not have.
    pub(crate) any_unnamed: bool,
    /// Whether any base whose identifier did not resolve is inherited
    /// virtually.
    pub(crate) any_unnamed_virtual: bool,
    /// The unnamed bases bindgen said are class template specializations.
    pub(crate) instantiations: Vec<InstantiationBase>,
    /// Whether any unnamed base is not among `instantiations`.
    pub(crate) any_unnamed_other: bool,
    /// The bases named with template arguments which name a template
    /// parameter, by the field bindgen gave each, with clang's spelling of
    /// them (183-dependent-base-spelling.patch).
    pub(crate) dependent: HashMap<String, String>,
    /// How many direct bases there are, named or not.
    pub(crate) count: usize,
}

/// A base class which is a class template specialization, as bindgen reported
/// it (86-base-class-instantiation.patch).
#[derive(Debug, Clone)]
pub struct InstantiationBase {
    /// The base's type as bindgen writes it, specialization marker included,
    /// where bindgen writes a field of that type for the base.
    pub(crate) rendered: Option<String>,
    /// The base as clang spells its canonical type, `Point<2>`.
    pub(crate) spelling: Option<SpecializationSpelling>,
    /// The primary template, where bindgen named it.
    pub(crate) template: Option<QualifiedName>,
    pub(crate) kind: InstantiationKind,
    pub(crate) is_public: bool,
    pub(crate) is_virtual: bool,
}

/// A class template specialization as C++ text spells it, read once into its
/// structure: as bindgen spells a base, the specialization an override's
/// member belongs to or one a using-declaration names
/// (91-base-class-instantiation-spelling.patch), or as a directive writes it.
///
/// Two are one where their keys are. The key is the structure where that
/// writes the text back in clang's style apart from whitespace and a leading
/// `::`, and holds no text of its own; otherwise it is the text without
/// those, as there is no structure to compare. A text with an attribute is
/// compared as text: the reader takes the attribute's spelling as one token,
/// so whitespace inside it would decide whether the text is read.
#[derive(Clone)]
pub struct SpecializationSpelling {
    text: String,
    key: SpellingKey,
}

impl std::fmt::Debug for SpecializationSpelling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.text, f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SpellingKey {
    Read(CppType),
    Unread(String),
}

impl SpecializationSpelling {
    /// `text`, read.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let compact = |text: &str| -> String {
            text.trim_start()
                .trim_start_matches("::")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect()
        };
        let unread = compact(text);
        let key = match CppType::parse_clang(text) {
            Ok(ty)
                if !ty.holds_opaque_text()
                    && !text.contains("__attribute__")
                    && compact(&ty.render(Style::CLANG)) == unread =>
            {
                SpellingKey::Read(ty)
            }
            Ok(_) | Err(_) => SpellingKey::Unread(unread),
        };
        Self {
            text: text.to_owned(),
            key,
        }
    }

    /// The text it was read from.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether its key is its structure.
    #[cfg(test)]
    pub const fn is_read(&self) -> bool {
        matches!(self.key, SpellingKey::Read(_))
    }
}

impl PartialEq for SpecializationSpelling {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for SpecializationSpelling {}

impl std::hash::Hash for SpecializationSpelling {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

/// A member of a class template specialization which a member function
/// overrides, as bindgen reported it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OverriddenMember {
    /// The specialization, `None` where bindgen could not spell it.
    pub(crate) specialization: Option<SpecializationSpelling>,
    /// The member of the template the specialization's was instantiated
    /// from, by USR.
    pub(crate) usr: String,
}

/// A base class of some type, as bindgen reported it.
#[derive(Debug, Clone)]
pub struct BaseClass {
    pub(crate) name: QualifiedName,
    /// Whether C++ inherits it virtually. Such a base sits at no fixed offset
    /// within the derived class, so the derived class's layout is not the
    /// layout of the fields bindgen emits for it.
    pub(crate) is_virtual: bool,
    pub(crate) is_public: bool,
}

/// What qualified lookup finds under one name in one namespace, as bindgen
/// reported it: every function, function template and using-declaration
/// declared there or in a namespace inline in it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NamespaceScopeName {
    /// How many declarations there are, a function declared more than once
    /// counting once.
    pub(crate) declarations: usize,
    /// Whether any of them is a function template or a using-declaration.
    pub(crate) has_other_than_functions: bool,
    /// Whether any of them is in an unnamed namespace, whose members lookup
    /// in the enclosing namespace finds only where it finds nothing else.
    pub(crate) in_unnamed_namespace: bool,
    /// What C++ wrote on the functions and their parameters.
    pub(crate) attributes: AttributeFacts,
    /// Whether any of the functions is `consteval`.
    pub(crate) has_consteval: bool,
}

/// What bindgen reported about the member functions of one name in a class
/// which may stop their addresses being taken.
#[derive(Debug, Default, Clone)]
pub struct MemberAddressFacts {
    /// What C++ wrote on them and their parameters.
    pub(crate) attributes: AttributeFacts,
    /// Whether any is `consteval`.
    pub(crate) has_consteval: bool,
    /// How many there are, whether or not bindgen generated anything for each.
    pub(crate) declarations: usize,
}

impl MemberAddressFacts {
    fn add(&mut self, attributes: &AttributeFacts, is_consteval: bool) {
        self.attributes.merge(attributes);
        self.has_consteval |= is_consteval;
        self.declarations += 1;
    }
}

/// A specialization of `std::hash`, `std::less` or `std::equal_to` which may
/// apply to an enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctorSpecialization {
    pub(crate) functor: StandardFunctor,
    /// Whether it was reported for the enum, rather than being a partial
    /// specialization, or one over an unknown type, which cannot be ruled out
    /// for it.
    pub(crate) of_the_enum: bool,
}

/// A base class before its identifier has been turned back into a name.
#[derive(Debug, Clone)]
struct ReportedBase {
    base: DiscoveredItemId,
    is_virtual: bool,
    is_public: bool,
    instantiation: Option<ReportedInstantiation>,
    /// The field bindgen gave the base and clang's spelling of it, where its
    /// template arguments name a template parameter.
    dependent: Option<(String, String)>,
}

/// A base class as the hoist of anonymous namespaces sees it.
#[derive(Debug, Clone)]
pub enum BindgenBase {
    /// A class bindgen emitted, by the path it emitted it at.
    Emitted(Namespace),
    /// An instantiation bindgen did not emit, as clang spells it.
    Spelled(String),
}

/// [`InstantiationBase`] before its template's identifier has been turned
/// back into a name.
#[derive(Debug, Clone)]
struct ReportedInstantiation {
    rendered: Option<String>,
    spelling: Option<SpecializationSpelling>,
    /// `spelling` with the anonymous namespaces clang writes in it.
    clang_spelling: Option<String>,
    template: Option<DiscoveredItemId>,
    kind: InstantiationKind,
}

#[derive(Debug, Default, Clone)]
/// Information communicated to us from bindgen using its `ParseCallbacks`
/// mechanism.
///
/// The various accessor methods here return `None` if a
/// given `QualifiedName` can't be found, because bindgen only tells us
/// information when it actually has it.
pub struct UnindexedParseCallbackResults {
    original_names: HashMap<DiscoveredItemId, CppOriginalName>,
    macros: MacroReplacements,
    virtuals: HashMap<DiscoveredItemId, Virtualness>,
    root_mod: Option<DiscoveredItemId>,
    visibility: HashMap<DiscoveredItemId, Visibility>,
    /// Every typedef and alias bindgen reported, with the item it is for.
    aliases: HashMap<DiscoveredItemId, DiscoveredItemId>,
    special_member_kinds: HashMap<DiscoveredItemId, SpecialMemberKind>,
    method_kinds: HashMap<DiscoveredItemId, MethodKind>,
    alias_templates: HashMap<DiscoveredItemId, AliasTemplateParams>,
    explicitness: HashMap<DiscoveredItemId, Explicitness>,
    discards_template_param: HashSet<DiscoveredItemId>,
    scoped_enums: HashSet<DiscoveredItemId>,
    /// The unqualified name of every named enum with an enumerator which
    /// bindgen parsed, whether or not it wrote it out. Unqualified because
    /// that is how clang spells an enum here.
    declared_enums: HashSet<String>,
    /// The enumerators of every anonymous enum bindgen parsed: such an enum
    /// is named by one of them, in `enum_style!` as in bindgen.
    anonymous_enumerators: HashSet<String>,
    /// Every enum bindgen wrote out, whatever its style, with its underlying
    /// type.
    enum_representations: HashMap<DiscoveredItemId, EnumRepresentation>,
    /// For each enum, the comparison operators whose two parameters are both
    /// it, as reported: one per declaration.
    enum_comparison_operators: HashMap<DiscoveredItemId, Vec<ComparisonOperator>>,
    /// The standard functors specialized for each enumeration.
    enum_functor_specializations: HashMap<DiscoveredItemId, Vec<StandardFunctor>>,
    /// The standard functors with a specialization which may apply to any
    /// enumeration.
    unruled_out_functor_specializations: Vec<StandardFunctor>,
    names: HashMap<DiscoveredItemId, ReportedName>,
    /// Every module bindgen reported, the root included.
    namespace_mods: HashSet<DiscoveredItemId>,
    /// The modules which stand for anonymous namespaces.
    anonymous_mods: HashSet<DiscoveredItemId>,
    /// Every name each module holding an anonymous namespace declares.
    declared_names: HashMap<DiscoveredItemId, Vec<DeclaredName>>,
    /// The classes and enums a declaration of their scope hides.
    hidden_class_names: HashSet<DiscoveredItemId>,
    /// What [`Self::find_shadowed`] finds, once indexing starts.
    shadowed: HashSet<DiscoveredItemId>,
    mods_for_items: HashMap<DiscoveredItemId, DiscoveredItemId>,
    bases: HashMap<DiscoveredItemId, Vec<ReportedBase>>,
    data_members: HashMap<DiscoveredItemId, Vec<DataMember>>,
    bitfield_accessors: HashMap<DiscoveredItemId, Vec<BitfieldAccessor>>,
    /// What C++ wrote on each declaration which has anything written on it.
    attribute_facts: HashMap<DiscoveredItemId, AttributeFacts>,
    /// What C++ wrote on each enumerator with anything written on it, by
    /// enum and the enumerator's C++ name.
    enumerator_attributes: HashMap<DiscoveredItemId, HashMap<String, AttributeFacts>>,
    /// What C++ wrote on each data member with anything written on it, by
    /// class and the member's Rust field name.
    data_member_attributes: HashMap<DiscoveredItemId, HashMap<String, AttributeFacts>>,
    exception_specifications: HashMap<DiscoveredItemId, ExceptionSpecifications>,
    explicit_object_members: HashSet<DiscoveredItemId>,
    consteval_functions: HashSet<DiscoveredItemId>,
    volatile_members: HashSet<DiscoveredItemId>,
    /// The classes and member functions C++ declared `final`.
    finals: HashSet<DiscoveredItemId>,
    /// The classes with a data member packing moved off its alignment.
    misaligned_members: HashSet<DiscoveredItemId>,
    /// The classes C++ takes to be abstract.
    abstract_classes: HashSet<DiscoveredItemId>,
    /// The classes and class templates which declare a virtual destructor.
    virtual_destructor_classes: HashSet<DiscoveredItemId>,
    /// The members of class template specializations each class overrides.
    overridden_template_members: HashMap<DiscoveredItemId, HashSet<OverriddenMember>>,
    /// The classes declared in a class template specialization.
    classes_in_specializations: HashSet<DiscoveredItemId>,
    /// The enums declared in a class template or in a specialization of one.
    enum_template_contexts: HashMap<DiscoveredItemId, EnumTemplateContext>,
    /// The function and variable templates declared at namespace scope, by
    /// their qualified C++ names.
    namespace_templates: Vec<(String, NamespaceTemplateKind)>,
    /// The named namespaces declared outside system headers, by their
    /// qualified C++ names, whether or not bindgen made a module of one.
    declared_namespaces: HashSet<String>,
    default_arguments: HashMap<DiscoveredItemId, usize>,
    parameter_names: HashMap<DiscoveredItemId, Vec<Option<String>>>,
    /// The methods bindgen generated for conversion functions, with what each
    /// converts to.
    conversion_function_methods: HashMap<DiscoveredItemId, ConversionTarget>,
    /// The methods bindgen generated for call operators.
    call_operator_methods: HashSet<DiscoveredItemId>,
    /// The functions and methods bindgen generated for comparison operators,
    /// with the comparison each is and what a call of it may find.
    comparison_functions: HashMap<DiscoveredItemId, ComparisonFunction>,
    /// The functions and methods bindgen generated for any other overloaded
    /// operator, with the operator each is and what a call of it may find.
    overloaded_operator_functions: HashMap<DiscoveredItemId, OverloadedOperatorFunction>,
    ref_qualifiers: HashMap<DiscoveredItemId, RefQualifier>,
    /// Kept apart from `names`: nothing is looked up through the index for a
    /// variable, whose facts are indexed by this name on their own.
    variable_names: HashMap<DiscoveredItemId, String>,
    /// The name bindgen generated each constant under.
    constant_names: HashMap<DiscoveredItemId, String>,
    /// The linkage of each function and variable.
    linkages: HashMap<DiscoveredItemId, LinkageFacts>,
    static_data_members: HashMap<DiscoveredItemId, ReportedStaticDataMember>,
    /// By the class template's id.
    template_static_data_members: HashMap<DiscoveredItemId, Vec<ReportedTemplateStaticDataMember>>,
    initialized_variables: HashSet<DiscoveredItemId>,
    class_keys: HashMap<DiscoveredItemId, ClassKey>,
    using_declarations: HashMap<DiscoveredItemId, Vec<UsingDeclaration>>,
    /// By the class which writes the declarations.
    enumerators_through_using: HashMap<DiscoveredItemId, Vec<ReportedEnumerators>>,
    template_member_functions: HashMap<DiscoveredItemId, Vec<TemplateMemberFunction>>,
    template_friend_operators: HashMap<DiscoveredItemId, Vec<TemplateMemberFunction>>,
    /// The class templates with a partial or explicit specialization, or an
    /// explicit instantiation (182-specialized-class-templates.patch).
    specialized_templates: HashSet<DiscoveredItemId>,
    varying_templates: HashSet<DiscoveredItemId>,
    unchecked_templates: HashMap<DiscoveredItemId, Vec<UncheckedUse>>,
    member_function_templates: HashMap<DiscoveredItemId, Vec<MemberFunctionTemplate>>,
    /// What may stop the address of each member function a class declares
    /// being taken, by name.
    member_attributes: HashMap<DiscoveredItemId, HashMap<String, MemberAddressFacts>>,
    conversion_functions: HashMap<DiscoveredItemId, Vec<ConversionFunction>>,
    call_operators: HashMap<DiscoveredItemId, Vec<CallOperator>>,
    /// The comparison operators each class declares, as a member or a friend,
    /// which bindgen generated nothing for.
    ungenerated_comparison_operators:
        HashMap<DiscoveredItemId, Vec<(ComparisonOperator, Visibility)>>,
    /// The other overloaded operators each class declares, as a member or a
    /// friend, which bindgen generated nothing for.
    ungenerated_overloaded_operators: HashMap<DiscoveredItemId, Vec<UngeneratedOverloadedOperator>>,
    layouts: HashMap<DiscoveredItemId, TypeLayout>,
    /// Keyed by the named, non-inline namespaces the declarations are in,
    /// outermost first, and the name.
    namespace_scope_names: HashMap<(Vec<String>, String), NamespaceScopeName>,
    namespace_scope_usings: Vec<NamespaceScopeUsing>,
    found_through_usings: HashMap<String, FoundThroughUsing>,
    /// Each member type bindgen generated as a member of the class whose
    /// public using-declaration exposes it, with the class declaring it.
    exposed_member_types: HashMap<DiscoveredItemId, DiscoveredItemId>,
    /// The qualified C++ name each type bindgen moved, or one inside it, had
    /// where it is declared.
    former_spellings: HashMap<DiscoveredItemId, String>,
}

impl UnindexedParseCallbackResults {
    /// Whether bindgen reported the variable `id` as `thread_local`.
    fn is_thread_local(&self, id: DiscoveredItemId) -> bool {
        self.linkages
            .get(&id)
            .is_some_and(|facts| facts.is_thread_local)
    }

    /// What bindgen would have reported for a mod hand-written in a test.
    /// Every name lookup starts from the root mod, so a
    /// [`Default::default()`] instance panics on the first one; nothing else
    /// is needed, because a lookup which finds no entry answers `None`, which
    /// is exactly "bindgen told us nothing about this name".
    #[cfg(test)]
    pub(crate) fn with_only_a_root_mod() -> Self {
        Self {
            root_mod: Some(DiscoveredItemId::new(0)),
            ..Default::default()
        }
    }

    pub(crate) fn index(
        mut self,
        parse_standard_puts_specifications_in_the_type: bool,
    ) -> ParseCallbackResults {
        // What clang reported its standard to be, unless the declarations it
        // reported contradict it. An unconditional non-throwing specification
        // is in the canonical type from C++17 and absent from it before,
        // whichever of the three ways C++ spelled it, so one that the canonical
        // type dropped is proof the parse predates C++17. The converse is not
        // proof of anything, which is why this can only ever take the answer
        // away.
        let specification_was_dropped =
            self.exception_specifications
                .values()
                .any(|specifications| {
                    matches!(
                        specifications.declared,
                        ExceptionSpecification::BasicNoexcept
                            | ExceptionSpecification::DynamicNone
                            | ExceptionSpecification::NoThrow
                    ) && specifications.canonical == ExceptionSpecification::None
                });
        let exception_specifications_are_part_of_the_type =
            parse_standard_puts_specifications_in_the_type && !specification_was_dropped;
        self.shadowed = self.find_shadowed();
        let mut index: HashMap<IndexKey, Filed<DiscoveredItemId>> = HashMap::new();
        for id in self.mods_for_items.keys() {
            let (Some(ReportedName { kind, name }), Some(Placement { parent, through })) =
                (self.names.get(id), self.placement(*id))
            else {
                continue;
            };
            index
                .entry(IndexKey {
                    kind: *kind,
                    name: NameAndParent {
                        parent,
                        name: name.clone(),
                    },
                })
                .or_default()
                .push(through, *id);
        }
        // A linkage (68-variable-linkage.patch) is indexed only under the name
        // 71-variable-cpp-name.patch reports for the same variable.
        let mut variable_linkages = HashMap::new();
        for (id, facts) in &self.linkages {
            if let Some(Filing { key, through }) =
                self.filing(*id, *id, |id| self.variable_names.get(&id))
            {
                file(&mut variable_linkages, key, through, *facts);
            }
        }
        // A member is filed under the name bindgen generated it as, in the
        // module enclosing its class, which is where that name is declared.
        let template_static_data_members = self
            .template_static_data_members
            .iter()
            .filter_map(|(class, members)| {
                let members = members
                    .iter()
                    .map(|member| TemplateStaticDataMember {
                        cpp_name: member.cpp_name.clone(),
                        is_public: member.is_public,
                        is_const: member.is_const,
                        is_thread_local: self.is_thread_local(member.id),
                        ty: member.ty.clone(),
                    })
                    .collect();
                Some((self.qualified_name(*class)?, members))
            })
            .collect();
        let mut static_data_members = HashMap::new();
        for (id, member) in &self.static_data_members {
            let (Some(Filing { key, through }), Some(class)) = (
                self.filing(member.class, *id, |_| Some(&member.final_name)),
                self.qualified_name(member.class),
            ) else {
                continue;
            };
            file(
                &mut static_data_members,
                key,
                through,
                StaticDataMember {
                    class,
                    cpp_name: member.cpp_name.clone(),
                    is_public: member.is_public,
                    is_const: member.is_const,
                    is_thread_local: self.is_thread_local(*id),
                },
            );
        }
        let variables = |ids: &mut dyn Iterator<Item = DiscoveredItemId>| {
            let mut filed = HashMap::new();
            for id in ids {
                if let Some(Filing { key, through }) =
                    self.filing(id, id, |id| self.variable_names.get(&id))
                {
                    file(&mut filed, key, through, ());
                }
            }
            filed
        };
        let thread_local_variables = variables(
            &mut self
                .linkages
                .iter()
                .filter(|(_, facts)| facts.is_thread_local)
                .map(|(id, _)| *id),
        );
        let mut variable_attributes = HashMap::new();
        for (id, facts) in &self.attribute_facts {
            if let Some(Filing { key, through }) = self.filing(*id, *id, |id| {
                self.variable_names
                    .get(&id)
                    .or_else(|| self.constant_names.get(&id))
            }) {
                file(&mut variable_attributes, key, through, facts.clone());
            }
        }
        // By the C++ name, which tells a keyword's escape from the variable
        // or constant C++ spells that way, as the Rust name does not.
        let mut namespace_value_attributes = HashMap::new();
        for (id, facts) in self.attribute_facts.iter().filter(|(id, _)| {
            !self.static_data_members.contains_key(*id)
                && (self.variable_names.contains_key(*id) || self.constant_names.contains_key(*id))
        }) {
            if let Some(Filing { key, through }) = self.filing(*id, *id, |id| {
                self.original_names.get(&id).map(|cpp| &cpp.0)
            }) {
                file(&mut namespace_value_attributes, key, through, facts.clone());
            }
        }
        let initialized_variables = variables(&mut self.initialized_variables.iter().copied());
        // Each variable at namespace scope by the name C++ gives it, which a
        // keyword's escape shares with no other: bindgen generates `type` and
        // a variable C++ spells `type_` under one name.
        // The C++ names of the constants emitted under each name, in the
        // order bindgen emitted them (110-constant-cpp-name.patch reports an
        // emitted constant's C++ name after emitting it).
        let mut constant_cpp_names = HashMap::new();
        for (id, cpp_name) in &self.original_names {
            if let Some(Filing { key, through }) =
                self.filing(*id, *id, |id| self.constant_names.get(&id))
            {
                file(&mut constant_cpp_names, key, through, cpp_name.0.clone());
            }
        }
        let mut namespace_variables = HashMap::new();
        for id in self
            .variable_names
            .keys()
            .filter(|id| !self.static_data_members.contains_key(*id))
        {
            if let Some(Filing { key, through }) = self.filing(*id, *id, |id| {
                self.original_names.get(&id).map(|cpp| &cpp.0)
            }) {
                let facts = VariableFacts {
                    is_thread_local: self.is_thread_local(*id),
                    is_initialized: self.initialized_variables.contains(id),
                    linkage: self.linkages.get(id).map(|facts| facts.linkage),
                    hidden_elsewhere: self
                        .linkages
                        .get(id)
                        .is_some_and(|facts| facts.hidden_elsewhere),
                };
                file(&mut namespace_variables, key, through, facts);
            }
        }

        let bases: HashMap<QualifiedName, BaseClasses> = self
            .bases
            .iter()
            .filter_map(|(derived, reported)| {
                let mut bases = BaseClasses {
                    count: reported.len(),
                    ..BaseClasses::default()
                };
                for base in reported {
                    bases.dependent.extend(base.dependent.clone());
                    if let Some(name) = self.qualified_name(base.base) {
                        bases.named.push(BaseClass {
                            name,
                            is_virtual: base.is_virtual,
                            is_public: base.is_public,
                        });
                    } else {
                        bases.any_unnamed = true;
                        bases.any_unnamed_virtual |= base.is_virtual;
                        if let Some(instantiation) = &base.instantiation {
                            bases.instantiations.push(InstantiationBase {
                                rendered: instantiation.rendered.clone(),
                                spelling: instantiation.spelling.clone(),
                                template: instantiation
                                    .template
                                    .and_then(|template| self.qualified_name(template)),
                                kind: instantiation.kind,
                                is_public: base.is_public,
                                is_virtual: base.is_virtual,
                            });
                        } else {
                            bases.any_unnamed_other = true;
                        }
                    }
                }
                Some((self.qualified_name(*derived)?, bases))
            })
            .collect();

        let alias_targets = self
            .aliases
            .iter()
            .filter_map(|(alias, target)| {
                Some((self.qualified_name(*alias)?, self.qualified_name(*target)?))
            })
            .collect();

        let class_graph = ClassGraph::from_reports(bases.iter(), |template| bases.get(template));

        let class_members = self.class_members();
        let usings = UsingIndex::new(
            self.using_declarations
                .iter()
                .filter_map(|(id, declarations)| {
                    Some((self.qualified_name(*id)?, declarations.clone()))
                })
                .collect(),
            self.using_declarations
                .keys()
                .filter_map(|id| {
                    let cpp_name = self.original_names.get(id)?.0.rsplit("::").next()?;
                    Some((self.qualified_name(*id)?, cpp_name.to_string()))
                })
                .collect(),
            self.namespace_scope_usings.clone(),
            self.found_through_usings.clone(),
        )
        .with_class_members(&class_members)
        .with_enumerators(
            self.enumerators_through_using
                .iter()
                .filter_map(|(id, reported)| {
                    let imports = reported
                        .iter()
                        .map(|reported| EnumeratorImport {
                            enumeration: reported
                                .enumeration
                                .and_then(|enumeration| self.qualified_name(enumeration)),
                            enumerator: reported.enumerator.clone(),
                            enumerators: reported.enumerators.clone(),
                            written: reported.written.clone(),
                            visibility: reported.visibility,
                            enumeration_is_public: false,
                        })
                        .collect();
                    Some((self.qualified_name(*id)?, imports))
                })
                .collect(),
            &class_members,
        );

        let template_member_functions = self
            .template_member_functions
            .iter()
            .filter_map(|(id, members)| Some((self.qualified_name(*id)?, members.clone())))
            .collect();

        let specialized_templates = self
            .specialized_templates
            .iter()
            .filter_map(|id| self.qualified_name(*id))
            .collect();
        let varying_templates = self
            .varying_templates
            .iter()
            .filter_map(|id| self.qualified_name(*id))
            .collect();

        let unchecked_templates = self
            .unchecked_templates
            .iter()
            .filter_map(|(id, uses)| Some((self.qualified_name(*id)?, uses.clone())))
            .collect();
        let template_friend_operators = self
            .template_friend_operators
            .iter()
            .filter_map(|(id, friends)| Some((self.qualified_name(*id)?, friends.clone())))
            .collect();

        let member_function_templates = self
            .member_function_templates
            .iter()
            .filter_map(|(id, members)| Some((self.qualified_name(*id)?, members.clone())))
            .collect();

        let member_attributes = self
            .member_attributes
            .iter()
            .filter_map(|(id, members)| Some((self.qualified_name(*id)?, members.clone())))
            .collect();

        let conversion_functions = self
            .conversion_functions
            .iter()
            .filter_map(|(id, functions)| Some((self.qualified_name(*id)?, functions.clone())))
            .collect();

        let call_operators = self
            .call_operators
            .iter()
            .filter_map(|(id, operators)| Some((self.qualified_name(*id)?, operators.clone())))
            .collect();

        let ungenerated_comparison_operators = self
            .ungenerated_comparison_operators
            .iter()
            .filter_map(|(id, operators)| Some((self.qualified_name(*id)?, operators.clone())))
            .collect();

        let ungenerated_overloaded_operators = self
            .ungenerated_overloaded_operators
            .iter()
            .filter_map(|(id, operators)| Some((self.qualified_name(*id)?, operators.clone())))
            .collect();

        let misaligned_members = self
            .misaligned_members
            .iter()
            .filter_map(|id| self.qualified_name(*id))
            .collect();

        let anonymous_namespaces = AnonymousNamespaces::new(
            self.anonymous_mods
                .iter()
                .filter_map(|id| self.bindgen_mod_path(*id)),
        );

        let hidden_class_names = self
            .hidden_class_names
            .iter()
            .filter_map(|id| self.qualified_name(*id))
            .collect();

        let exposed_type_names = self
            .former_spellings
            .keys()
            .filter_map(|id| self.qualified_name(*id))
            .collect();

        let bindgen_bases = self
            .bases
            .iter()
            .filter_map(|(derived, reported)| {
                let bases = reported
                    .iter()
                    .filter_map(|base| {
                        self.bindgen_item_path(base.base)
                            .map(BindgenBase::Emitted)
                            .or_else(|| {
                                base.instantiation
                                    .as_ref()?
                                    .clang_spelling
                                    .clone()
                                    .map(BindgenBase::Spelled)
                            })
                    })
                    .collect();
                Some((self.bindgen_item_path(*derived)?, bases))
            })
            .collect();

        let declared_names: HashMap<Namespace, Vec<DeclaredName>> = self
            .declared_names
            .iter()
            .filter_map(|(id, names)| {
                let path = if Some(*id) == self.root_mod {
                    Namespace::new()
                } else {
                    self.bindgen_mod_path(*id)?
                };
                Some((path, names.clone()))
            })
            .collect();

        // A class or enum declared in an anonymous namespace, or in a
        // namespace inside one, has internal linkage, and so has every
        // function naming it, unless the name is the named scope's own type.
        // A typedef is the type it names.
        let internal_types = self
            .names
            .iter()
            .filter(|(id, reported)| {
                matches!(reported.kind, NameKind::Type)
                    && !self.aliases.contains_key(*id)
                    && self.declared_in_anonymous_namespace(**id)
            })
            .filter_map(|(id, _)| self.qualified_name(*id))
            .filter(|name| !declared_by_its_scope(&declared_names, &anonymous_namespaces, name))
            .collect();

        ParseCallbackResults {
            results: self,
            exception_specifications_are_part_of_the_type,
            index,
            variable_linkages,
            static_data_members,
            template_static_data_members,
            thread_local_variables,
            variable_attributes,
            namespace_value_attributes,
            initialized_variables,
            misaligned_members,
            anonymous_namespaces,
            declared_names,
            bindgen_bases,
            hidden_class_names,
            exposed_type_names,
            internal_types,
            namespace_variables,
            constant_cpp_names,
            class_graph,
            alias_targets,
            bases,
            usings,
            template_member_functions,
            template_friend_operators,
            specialized_templates,
            varying_templates,
            unchecked_templates,
            member_function_templates,
            member_attributes,
            conversion_functions,
            call_operators,
            ungenerated_comparison_operators,
            ungenerated_overloaded_operators,
        }
    }

    /// Where `id` is filed: see [`Placement`]. `None` for an item never
    /// placed in a module.
    /// Whether an anonymous namespace encloses `id`, however far out.
    fn declared_in_anonymous_namespace(&self, id: DiscoveredItemId) -> bool {
        let mut item = id;
        while let Some(parent) = self.mods_for_items.get(&item) {
            if self.anonymous_mods.contains(parent) {
                return true;
            }
            item = *parent;
        }
        false
    }

    fn placement(&self, id: DiscoveredItemId) -> Option<Placement> {
        let mut parent = *self.mods_for_items.get(&id)?;
        let mut through = Vec::new();
        while self.anonymous_mods.contains(&parent) {
            through.push(parent);
            parent = *self.mods_for_items.get(&parent)?;
        }
        through.reverse();
        Some(Placement { parent, through })
    }

    /// Where the name `name_of` gives `named` is filed: beside `placed`,
    /// which is `named` itself or the class of a static data member.
    fn filing<'a>(
        &'a self,
        placed: DiscoveredItemId,
        named: DiscoveredItemId,
        name_of: impl FnOnce(DiscoveredItemId) -> Option<&'a String>,
    ) -> Option<Filing> {
        let Placement { parent, through } = self.placement(placed)?;
        Some(Filing {
            key: NameAndParent {
                parent,
                name: name_of(named)?.clone(),
            },
            through,
        })
    }

    /// The classes and member types bindgen generated, for lookup of the
    /// member type a class-scope using-declaration names.
    fn class_members(&self) -> ClassMembers {
        let mut classes = HashMap::new();
        let mut own_public: HashMap<QualifiedName, bool> = HashMap::new();
        // Each nested type with the C++ name of the class enclosing it and
        // its own name.
        let mut nested = Vec::new();
        for (id, reported) in &self.names {
            if reported.kind != NameKind::Type {
                continue;
            }
            let Some(name) = self.qualified_name(*id) else {
                continue;
            };
            let name = ApiName::new_from_qualified_name_and_cpp_name(
                name,
                self.original_names.get(id).cloned(),
            );
            for spelling in name.cpp_spellings() {
                classes.insert(spelling, name.name.clone());
            }
            own_public.insert(name.name.clone(), !self.visibility.contains_key(id));
            if let Some((enclosing, member)) = name
                .nested_cpp_spelling()
                .as_deref()
                .and_then(|spelling| spelling.rsplit_once("::"))
            {
                nested.push((name.name.clone(), enclosing.to_string(), member.to_string()));
            }
        }
        let enclosing: HashMap<&QualifiedName, &QualifiedName> = nested
            .iter()
            .filter_map(|(name, enclosing, _)| Some((name, classes.get(enclosing)?)))
            .collect();
        // Public, and so is every class enclosing it.
        let reachable = |name: &QualifiedName| {
            let mut here = name;
            for _ in 0..=enclosing.len() {
                if own_public.get(here) == Some(&false) {
                    return false;
                }
                match enclosing.get(here) {
                    Some(outer) => here = outer,
                    None => return true,
                }
            }
            false
        };
        let mut types: HashMap<_, _> = nested
            .iter()
            .filter_map(|(name, enclosing, member)| {
                Some((
                    (classes.get(enclosing)?.clone(), member.clone()),
                    (name.clone(), reachable(name)),
                ))
            })
            .collect();
        // A member type bindgen moved into the class exposing it is still a
        // member of the class declaring it, for other classes' declarations.
        for (moved, declaring) in &self.exposed_member_types {
            let (Some(moved), Some(declaring)) =
                (self.qualified_name(*moved), self.qualified_name(*declaring))
            else {
                continue;
            };
            if let Some((_, _, member)) = nested.iter().find(|(name, _, _)| *name == moved) {
                let reachable = reachable(&moved);
                types.insert((declaring, member.clone()), (moved, reachable));
            }
        }
        // Clang spells such a type, and those inside it, through that class.
        let former: Vec<(String, QualifiedName)> = self
            .former_spellings
            .iter()
            .filter_map(|(id, spelling)| Some((spelling.clone(), self.qualified_name(*id)?)))
            .collect();
        classes.extend(former);
        let mut data = HashMap::new();
        for (class, members) in &self.data_members {
            let Some(class) = self.qualified_name(*class) else {
                continue;
            };
            for member in members {
                if let Some(cpp_name) = &member.cpp_name {
                    data.insert(
                        (class.clone(), cpp_name.clone()),
                        DeclaredDataMember {
                            is_static: false,
                            is_public: member.is_public,
                        },
                    );
                }
            }
        }
        for member in self.static_data_members.values() {
            if let Some(class) = self.qualified_name(member.class) {
                data.insert(
                    (class, member.cpp_name.clone()),
                    DeclaredDataMember {
                        is_static: true,
                        is_public: member.is_public,
                    },
                );
            }
        }
        ClassMembers {
            classes,
            types,
            data,
        }
    }

    /// The name autocxx knows an item by, from the name and the namespace
    /// bindgen reported for it - the inverse of
    /// [`ParseCallbackResults::id_by_name`], for the facts bindgen reports by
    /// identifier rather than by name. Anonymous namespaces are left out, as
    /// the conversion hoists what they declare into the enclosing scope.
    ///
    /// `None` for an item bindgen never named - a template instantiation, which
    /// it announces through no callback - for one it named but never placed
    /// in a module, which is one it abandoned before emitting anything: a class
    /// with non-type template parameters, say - and for one in an anonymous
    /// namespace which a declaration of the enclosing scope hides.
    fn qualified_name(&self, id: DiscoveredItemId) -> Option<QualifiedName> {
        if self.shadowed.contains(&id) {
            return None;
        }
        let name = &self.names.get(&id)?.name;
        let mods = self.enclosing_mods(id)?;
        if mods.iter().any(|module| self.shadowed.contains(module)) {
            return None;
        }
        let ns = mods
            .into_iter()
            .filter(|parent| !self.anonymous_mods.contains(parent))
            .map(|parent| {
                self.names
                    .get(&parent)
                    .map(|reported| reported.name.clone())
            })
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .fold(Namespace::new(), |ns, segment| ns.push(segment));
        Some(QualifiedName::new(&ns, make_ident(name)))
    }

    /// The path bindgen emitted the item `id` at, anonymous namespaces
    /// included and the root left out.
    fn bindgen_item_path(&self, id: DiscoveredItemId) -> Option<Namespace> {
        let parent = *self.mods_for_items.get(&id)?;
        let ns = if Some(parent) == self.root_mod {
            Namespace::new()
        } else {
            self.bindgen_mod_path(parent)?
        };
        Some(ns.push(self.names.get(&id)?.name.clone()))
    }

    /// The modules enclosing `id` below the root, outermost first. The walk
    /// terminates because each step moves to the enclosing module and the
    /// root module is reported with no parent at all.
    fn enclosing_mods(&self, id: DiscoveredItemId) -> Option<Vec<DiscoveredItemId>> {
        let root = self.root_mod?;
        let mut mods = Vec::new();
        let mut parent = *self.mods_for_items.get(&id)?;
        while parent != root {
            mods.push(parent);
            parent = *self.mods_for_items.get(&parent)?;
        }
        mods.reverse();
        Some(mods)
    }

    /// The path bindgen emitted the module `id` at, anonymous namespaces
    /// included.
    fn bindgen_mod_path(&self, id: DiscoveredItemId) -> Option<Namespace> {
        self.enclosing_mods(id)?
            .into_iter()
            .chain(std::iter::once(id))
            .map(|module| {
                self.names
                    .get(&module)
                    .map(|reported| reported.name.clone())
            })
            .collect::<Option<Vec<_>>>()
            .map(|segments| {
                segments
                    .into_iter()
                    .fold(Namespace::new(), |ns, segment| ns.push(segment))
            })
    }

    /// The types and namespaces declared through anonymous namespaces which
    /// one of the same name declared through fewer of them hides: C++ finds
    /// that one by the name of the scope, and the hoist drops the others.
    fn find_shadowed(&self) -> HashSet<DiscoveredItemId> {
        let mut by_name: HashMap<(DiscoveredItemId, &str), Vec<(DiscoveredItemId, usize)>> =
            HashMap::new();
        for (id, ReportedName { kind, name }) in &self.names {
            if matches!(kind, NameKind::Function) {
                continue;
            }
            if let Some(Placement { parent, through }) = self.placement(*id) {
                by_name
                    .entry((parent, name.as_str()))
                    .or_default()
                    .push((*id, through.len()));
            }
        }
        by_name
            .into_values()
            .flat_map(|declared| {
                let fewest = declared.iter().map(|(_, depth)| *depth).min().unwrap_or(0);
                declared
                    .into_iter()
                    .filter(move |(_, depth)| *depth > fewest)
                    .map(|(id, _)| id)
            })
            .collect()
    }
}

/// Which of the two readings bindgen reports for a function answers.
///
/// The declaration's own kind, except for `noexcept(expr)`: that says only that
/// the specification is conditional, and the canonical function type is where
/// clang resolved the operand. A specification is part of a function's type
/// only from C++17, so `part_of_the_type` says whether there is anything there
/// to read; where there is not, `ComputedNoexcept` stands and says that nothing
/// here knows which way the operand went.
///
/// No other declared kind is answered from the canonical type. A pre-C++17
/// canonical type reports `None` for every function however it was declared, so
/// reading one for a `noexcept` member would turn "does not throw" into "may
/// throw anything", and a consumer reproducing that on an override would write
/// one looser than the method it overrides - which is ill-formed, so the build
/// breaks rather than the binding being wrong.
const fn resolve_exception_specification(
    specifications: ExceptionSpecifications,
    part_of_the_type: bool,
) -> ExceptionSpecification {
    match specifications.declared {
        ExceptionSpecification::ComputedNoexcept if part_of_the_type => specifications.canonical,
        declared => declared,
    }
}

/// A version of [`UnindexedParseCallbackResults`] with an index constructed
/// for efficient access.
pub struct ParseCallbackResults {
    results: UnindexedParseCallbackResults,
    /// Whether the standard the headers were parsed at makes a function's
    /// exception specification part of its type, which is what decides whether
    /// [`Self::get_exception_specification`] can resolve a `noexcept(expr)`.
    exception_specifications_are_part_of_the_type: bool,
    index: HashMap<IndexKey, Filed<DiscoveredItemId>>,
    variable_linkages: HashMap<NameAndParent, Filed<LinkageFacts>>,
    static_data_members: HashMap<NameAndParent, Filed<StaticDataMember>>,
    template_static_data_members: HashMap<QualifiedName, Vec<TemplateStaticDataMember>>,
    /// The `thread_local` variables at namespace scope.
    thread_local_variables: HashMap<NameAndParent, Filed<()>>,
    /// What C++ wrote on each variable or constant which has anything written
    /// on it, by the name bindgen generated it under.
    variable_attributes: HashMap<NameAndParent, Filed<AttributeFacts>>,
    /// The same, for each at namespace scope, by its C++ name.
    namespace_value_attributes: HashMap<NameAndParent, Filed<AttributeFacts>>,
    /// The variables generated as statics whose initializers clang evaluated.
    initialized_variables: HashMap<NameAndParent, Filed<()>>,
    misaligned_members: HashSet<QualifiedName>,
    anonymous_namespaces: AnonymousNamespaces,
    /// Every name each module holding an anonymous namespace declares, by
    /// the path bindgen emitted the module at.
    declared_names: HashMap<Namespace, Vec<DeclaredName>>,
    /// The bases of each class, by the paths bindgen emitted them at.
    bindgen_bases: HashMap<Namespace, Vec<BindgenBase>>,
    /// The classes and enums a declaration of their scope hides, which C++
    /// names only with an elaborated type specifier.
    hidden_class_names: HashSet<QualifiedName>,
    /// The types bindgen generated as members of a class whose public
    /// using-declaration exposes them, and those inside them: C++ names each
    /// through that declaration.
    exposed_type_names: HashSet<QualifiedName>,
    /// The types declared in anonymous namespaces, by the names the
    /// enclosing scopes give them.
    internal_types: HashSet<QualifiedName>,
    /// What C++ says of each variable at namespace scope, by its C++ name.
    namespace_variables: HashMap<NameAndParent, Filed<VariableFacts>>,
    /// The C++ names of the constants bindgen emitted under each name, in the
    /// order it emitted them, each its own entry.
    constant_cpp_names: HashMap<NameAndParent, Filed<String>>,
    bases: HashMap<QualifiedName, BaseClasses>,
    /// `bases` as a graph, built once here for every reader of it.
    class_graph: ClassGraph,
    alias_targets: HashMap<QualifiedName, QualifiedName>,
    /// Every `using` bindgen reported.
    usings: UsingIndex,
    template_member_functions: HashMap<QualifiedName, Vec<TemplateMemberFunction>>,
    /// The class templates a specialization's definition may not be the
    /// primary template's for.
    specialized_templates: HashSet<QualifiedName>,
    varying_templates: HashSet<QualifiedName>,
    unchecked_templates: HashMap<QualifiedName, Vec<UncheckedUse>>,
    /// The overloaded operators each class template declares friends, which
    /// are no members and so are kept apart from them.
    template_friend_operators: HashMap<QualifiedName, Vec<TemplateMemberFunction>>,
    member_function_templates: HashMap<QualifiedName, Vec<MemberFunctionTemplate>>,
    member_attributes: HashMap<QualifiedName, HashMap<String, MemberAddressFacts>>,
    conversion_functions: HashMap<QualifiedName, Vec<ConversionFunction>>,
    call_operators: HashMap<QualifiedName, Vec<CallOperator>>,
    ungenerated_comparison_operators: HashMap<QualifiedName, Vec<(ComparisonOperator, Visibility)>>,
    ungenerated_overloaded_operators: HashMap<QualifiedName, Vec<UngeneratedOverloadedOperator>>,
}

impl ParseCallbackResults {
    fn get_item_by_parentage(
        &self,
        kind: NameKind,
        scope: &Placement,
        name: String,
    ) -> Option<DiscoveredItemId> {
        self.index
            .get(&IndexKey {
                kind,
                name: NameAndParent {
                    parent: scope.parent,
                    name,
                },
            })?
            .find(&scope.through)
            .copied()
    }

    /// What is filed in `map` under `name` in the scope `ns` names.
    fn find_filed<'a, T>(
        &self,
        map: &'a HashMap<NameAndParent, Filed<T>>,
        ns: &Namespace,
        name: &str,
    ) -> Option<&'a T> {
        let Placement { parent, through } = self.mod_id_by_namespace(ns)?;
        map.get(&NameAndParent {
            parent,
            name: name.to_string(),
        })?
        .find(&through)
    }

    /// The C++ name of the function bindgen generated as `name`, without the
    /// suffix [`AutocxxParseCallbacks`] renames every function with.
    pub(crate) fn get_fn_original_name(&self, name: &QualifiedName) -> Option<CppOriginalName> {
        self.function_id(name)
            .and_then(|id| self.results.original_names.get(&id))
            .map(|original| CppOriginalName(strip_bindgen_original_suffix(&original.0)))
    }

    /// The C++ name of the type bindgen generated as `name`.
    pub(crate) fn get_original_name(&self, name: &QualifiedName) -> Option<CppOriginalName> {
        self.type_id(name)
            .and_then(|id| self.results.original_names.get(&id).cloned())
    }

    /// What bindgen reported of the function it generated as `name`, with the
    /// calling convention its `extern` block says.
    pub(crate) fn function_facts(
        &self,
        name: &QualifiedName,
        calling_convention: CallingConvention,
    ) -> FunctionFacts {
        let conversion = self.conversion_target(name).map(SpecialName::Conversion);
        let call = self.is_call_operator(name).then_some(SpecialName::Call);
        let operator = self.operator(name).map(SpecialName::Operator);
        FunctionFacts {
            virtualness: self.get_virtualness(name),
            cpp_vis: self.get_fn_cpp_visibility(name),
            special_member: self.special_member_kind(name),
            method_kind: self.get_method_kind(name),
            is_deleted: self.get_deleted_or_defaulted(name),
            attributes: self.function_attributes(name),
            object: ObjectParameter {
                ref_qualifier: self
                    .get_ref_qualifier(name)
                    .map(CppRefQualifier::from)
                    .unwrap_or_default(),
                is_volatile: self.is_volatile_member(name),
                explicit_object: self.is_explicit_object_member(name),
            },
            exception_specification: self.get_exception_specification(name),
            is_consteval: self.is_consteval_function(name),
            is_final: self.is_final_member(name),
            special_name: conversion.or(call).or(operator),
            calling_convention,
            defaulted_parameters: self.defaulted_parameters(name),
            cpp_param_names: self.parameter_names(name),
            linkage: self.function_linkage(name).map(|facts| facts.linkage),
            hidden_elsewhere: self
                .function_linkage(name)
                .is_some_and(|facts| facts.hidden_elsewhere),
            inline_without_definition: self
                .function_linkage(name)
                .is_some_and(|facts| facts.inline_without_definition),
        }
    }

    fn function_linkage(&self, name: &QualifiedName) -> Option<&LinkageFacts> {
        self.function_id(name)
            .and_then(|id| self.results.linkages.get(&id))
    }

    fn get_virtualness(&self, name: &QualifiedName) -> Option<Virtualness> {
        self.function_id(name)
            .and_then(|id| self.results.virtuals.get(&id).copied())
    }

    fn id_by_name(&self, kind: NameKind, name: &QualifiedName) -> Option<DiscoveredItemId> {
        let scope = self.mod_id_by_namespace(name.get_namespace())?;
        self.get_item_by_parentage(kind, &scope, name.get_final_item().to_string())
    }

    /// The struct, union, enum or alias bindgen generated as `name`.
    fn type_id(&self, name: &QualifiedName) -> Option<DiscoveredItemId> {
        self.id_by_name(NameKind::Type, name)
    }

    /// The function or method bindgen generated as `name`, by the name with
    /// the rename's suffix taken off.
    fn function_id(&self, name: &QualifiedName) -> Option<DiscoveredItemId> {
        self.id_by_name(NameKind::Function, name)
    }

    /// `None` where bindgen generated nothing at all: it reports the root
    /// module only when it emits one.
    const fn get_root_mod(&self) -> Option<DiscoveredItemId> {
        self.results.root_mod
    }

    /// How C++ spells each namespace bindgen gave a module name of its own,
    /// which it does to one named after a Rust keyword.
    pub(crate) fn namespace_spellings(&self) -> NamespaceSpellings {
        let mut spellings = NamespaceSpellings::default();
        let results = &self.results;
        for id in &results.namespace_mods {
            let Some(mods) = results.enclosing_mods(*id) else {
                continue;
            };
            if results.anonymous_mods.contains(id)
                || mods
                    .iter()
                    .chain(std::iter::once(id))
                    .any(|module| results.shadowed.contains(module))
            {
                continue;
            }
            let named = mods
                .iter()
                .chain(std::iter::once(id))
                .filter(|module| !results.anonymous_mods.contains(*module))
                .map(|module| {
                    let rust = results.names.get(module)?.name.clone();
                    let cpp = results
                        .original_names
                        .get(module)
                        .map_or_else(|| rust.clone(), |cpp| cpp.for_validation().to_string());
                    Some((rust, cpp))
                })
                .collect::<Option<Vec<_>>>();
            let Some(named) = named else {
                continue;
            };
            let (rust_path, cpp_path): (Vec<_>, Vec<_>) = named.into_iter().unzip();
            spellings.insert(
                rust_path
                    .into_iter()
                    .fold(Namespace::new(), |ns, segment| ns.push(segment)),
                CppName::written_path(cpp_path),
            );
        }
        spellings
    }

    /// The scope `namespace` names: the module its names are filed in, and
    /// the anonymous namespaces it spells inside that.
    fn mod_id_by_namespace(&self, namespace: &Namespace) -> Option<Placement> {
        let mut scope = Placement {
            parent: self.get_root_mod()?,
            through: Vec::new(),
        };
        for segment in namespace.iter() {
            let id =
                self.get_item_by_parentage(NameKind::Namespace, &scope, segment.to_string())?;
            if self.results.anonymous_mods.contains(&id) {
                scope.through.push(id);
            } else {
                scope = Placement {
                    parent: id,
                    through: Vec::new(),
                };
            }
        }
        Some(scope)
    }

    /// Whether bindgen generated `name` for a typedef or alias.
    pub(crate) fn is_alias(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.aliases.contains_key(&id))
    }

    /// What each typedef and alias bindgen reported is for, where that has a
    /// name: the next one of a chain, not its end.
    pub(crate) const fn alias_targets(&self) -> &HashMap<QualifiedName, QualifiedName> {
        &self.alias_targets
    }

    /// The modules which stand for anonymous namespaces.
    pub(crate) const fn anonymous_namespaces(&self) -> &AnonymousNamespaces {
        &self.anonymous_namespaces
    }

    /// The classes and enums a declaration of their scope hides, which C++
    /// names only with an elaborated type specifier.
    pub(crate) const fn hidden_class_names(&self) -> &HashSet<QualifiedName> {
        &self.hidden_class_names
    }

    /// The types C++ names through a using-declaration which exposes them or
    /// a type enclosing them.
    pub(crate) const fn exposed_type_names(&self) -> &HashSet<QualifiedName> {
        &self.exposed_type_names
    }

    /// The bases of the class bindgen emitted at `path`.
    pub(crate) fn bindgen_bases(&self, path: &Namespace) -> &[BindgenBase] {
        self.bindgen_bases.get(path).map_or(&[], Vec::as_slice)
    }

    /// Every name the module bindgen emitted at `ns` declares, whether or not
    /// bindgen generated it, if the module holds an anonymous namespace.
    pub(crate) fn declared_names(&self, ns: &Namespace) -> &[DeclaredName] {
        self.declared_names.get(ns).map_or(&[], Vec::as_slice)
    }

    /// Whether `name` is a type declared in an anonymous namespace, which has
    /// internal linkage: a function naming it can only be defined in each C++
    /// file which calls it.
    #[must_use]
    pub(crate) fn has_internal_linkage(&self, name: &QualifiedName) -> bool {
        self.internal_types.contains(name)
    }

    /// The anonymous namespaces enclosing the type bindgen generated as
    /// `name`, outermost first, each as the number of named namespaces of
    /// `name`'s namespace around it. None for a type bindgen did not report.
    #[must_use]
    pub(crate) fn anonymous_namespaces_enclosing(&self, name: &QualifiedName) -> Vec<usize> {
        let results = &self.results;
        let Some(mods) = self.type_id(name).and_then(|id| results.enclosing_mods(id)) else {
            return Vec::new();
        };
        let mut named = 0;
        let mut anonymous = Vec::new();
        for module in mods {
            if results.anonymous_mods.contains(&module) {
                anonymous.push(named);
            } else {
                named += 1;
            }
        }
        anonymous
    }

    /// Whether a header declares a type `name`, by the name the enclosing
    /// scope gives it, in an anonymous namespace, whether or not bindgen
    /// generated it, and C++ finds it by that name: a named scope's own type
    /// of the name is found first.
    pub(crate) fn declares_type_in_anonymous_namespace(&self, name: &QualifiedName) -> bool {
        if declared_by_its_scope(&self.declared_names, &self.anonymous_namespaces, name) {
            return false;
        }
        self.internal_types.contains(name)
            || types_declared(&self.declared_names, &self.anonymous_namespaces, name)
                .any(|declared| !declared.anonymous_namespaces.is_empty())
    }

    /// The access C++ gave the type or typedef bindgen generated as `name`.
    pub(crate) fn get_cpp_visibility(&self, name: &QualifiedName) -> Visibility {
        self.type_id(name)
            .and_then(|id| self.results.visibility.get(&id).copied())
            .unwrap_or(Visibility::Public)
    }

    /// The access C++ gave the function bindgen generated as `name`.
    fn get_fn_cpp_visibility(&self, name: &QualifiedName) -> Visibility {
        self.function_id(name)
            .and_then(|id| self.results.visibility.get(&id).copied())
            .unwrap_or(Visibility::Public)
    }

    /// What bindgen reported of the `operator=` it declared as `ident` in
    /// namespace `ns`. `None` where `ident` is no such declaration.
    pub(crate) fn assignment_operator(
        &self,
        ns: &Namespace,
        ident: &str,
    ) -> Option<AssignmentOperatorFacts> {
        let scope = self.mod_id_by_namespace(ns)?;
        let id =
            self.get_item_by_parentage(NameKind::Function, &scope, assignment_operator_key(ident))?;
        matches!(
            self.results.special_member_kinds.get(&id),
            Some(SpecialMemberKind::AssignmentOperator)
        )
        .then(|| AssignmentOperatorFacts {
            explicitness: self.results.explicitness.get(&id).copied(),
            visibility: self
                .results
                .visibility
                .get(&id)
                .copied()
                .unwrap_or(Visibility::Public),
            is_virtual: self.results.virtuals.contains_key(&id),
            ref_qualifier: self.results.ref_qualifiers.get(&id).copied(),
            is_consteval: self.results.consteval_functions.contains(&id),
            is_volatile: self.results.volatile_members.contains(&id),
            explicit_object: self.results.explicit_object_members.contains(&id),
            exception_specification: self
                .results
                .exception_specifications
                .get(&id)
                .copied()
                .map_or(ExceptionSpecification::None, |specifications| {
                    resolve_exception_specification(
                        specifications,
                        self.exception_specifications_are_part_of_the_type,
                    )
                }),
        })
    }

    fn special_member_kind(&self, name: &QualifiedName) -> Option<SpecialMemberKind> {
        self.function_id(name)
            .and_then(|id| self.results.special_member_kinds.get(&id).copied())
    }

    /// What C++ says a method is. `None` means bindgen reported no kind for
    /// this function: it is either a free function, which has no method kind,
    /// or one autocxx synthesized and bindgen never saw.
    fn get_method_kind(&self, name: &QualifiedName) -> Option<MethodKind> {
        self.function_id(name)
            .and_then(|id| self.results.method_kinds.get(&id).copied())
    }

    /// Whether C++ declared a member function with a C++23 explicit object
    /// parameter.
    fn is_explicit_object_member(&self, name: &QualifiedName) -> bool {
        self.function_id(name)
            .is_some_and(|id| self.results.explicit_object_members.contains(&id))
    }

    /// Whether C++ declared a function bindgen generated `consteval`.
    fn is_consteval_function(&self, name: &QualifiedName) -> bool {
        self.function_id(name)
            .is_some_and(|id| self.results.consteval_functions.contains(&id))
    }

    /// How many trailing parameters of a function bindgen generated have a
    /// default argument.
    fn defaulted_parameters(&self, name: &QualifiedName) -> usize {
        self.function_id(name)
            .and_then(|id| self.results.default_arguments.get(&id).copied())
            .unwrap_or_default()
    }

    /// The name C++ gives each parameter of a function bindgen generated,
    /// `None` for an unnamed one: see [`crate::conversion::api::FuncToConvert`].
    fn parameter_names(&self, name: &QualifiedName) -> Vec<Option<String>> {
        self.function_id(name)
            .and_then(|id| self.results.parameter_names.get(&id).cloned())
            .unwrap_or_default()
    }

    /// Whether C++ declared a member function `volatile`.
    fn is_volatile_member(&self, name: &QualifiedName) -> bool {
        self.function_id(name)
            .is_some_and(|id| self.results.volatile_members.contains(&id))
    }

    /// Whether C++ declared a member function `final`.
    fn is_final_member(&self, name: &QualifiedName) -> bool {
        self.function_id(name)
            .is_some_and(|id| self.results.finals.contains(&id))
    }

    /// Whether C++ declared a class `final`.
    pub(crate) fn is_final_class(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.finals.contains(&id))
    }

    /// Whether C++ takes a class to be abstract.
    pub(crate) fn is_abstract_class(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.abstract_classes.contains(&id))
    }

    /// Whether a class or class template declares a virtual destructor.
    pub(crate) fn declares_virtual_destructor(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.virtual_destructor_classes.contains(&id))
    }

    /// The members of class template specializations which a class's member
    /// functions override, directly or through the functions they override.
    pub(crate) fn overridden_template_members(
        &self,
        name: &QualifiedName,
    ) -> Option<&HashSet<OverriddenMember>> {
        self.type_id(name)
            .and_then(|id| self.results.overridden_template_members.get(&id))
    }

    /// What a method bindgen generated for a conversion function converts to,
    /// as the declaration spells it; `None` for any other function.
    fn conversion_target(&self, name: &QualifiedName) -> Option<ConversionTarget> {
        self.function_id(name)
            .and_then(|id| self.results.conversion_function_methods.get(&id).cloned())
    }

    /// Whether bindgen generated this function for a call operator.
    fn is_call_operator(&self, name: &QualifiedName) -> bool {
        self.function_id(name)
            .is_some_and(|id| self.results.call_operator_methods.contains(&id))
    }

    /// The operator bindgen generated this function for, if it is a
    /// comparison or another overloaded operator; `None` for any other
    /// function, one C++ itself names `operator_eq` included.
    fn operator(&self, name: &QualifiedName) -> Option<CppOperator> {
        self.comparison_function(name)
            .map(|function| CppOperator::Comparison(function.operator))
            .or_else(|| {
                self.overloaded_operator_function(name)
                    .map(|function| CppOperator::Overloaded(function.operator))
            })
    }

    /// What bindgen reported of the overloaded operator other than a
    /// comparison it generated this function for, if it is one.
    pub(crate) fn overloaded_operator_function(
        &self,
        name: &QualifiedName,
    ) -> Option<OverloadedOperatorFunction> {
        self.function_id(name)
            .and_then(|id| self.results.overloaded_operator_functions.get(&id).copied())
    }

    /// What bindgen reported of the comparison operator it generated this
    /// function for, if it is one.
    pub(crate) fn comparison_function(&self, name: &QualifiedName) -> Option<ComparisonFunction> {
        self.function_id(name)
            .and_then(|id| self.results.comparison_functions.get(&id).copied())
    }

    /// The class-key C++ defined a struct, class or union with.
    pub(crate) fn get_class_key(&self, name: &QualifiedName) -> Option<ClassKey> {
        self.type_id(name)
            .and_then(|id| self.results.class_keys.get(&id).copied())
    }

    /// The linkage C++ gave a variable bindgen declared as an `extern` static.
    pub(crate) fn get_variable_linkage(&self, name: &QualifiedName) -> Option<CppLinkage> {
        self.variable_linkage(name).map(|facts| facts.linkage)
    }

    /// Whether a variable bindgen declared as an `extern` static has hidden
    /// visibility and no definition in the translation unit.
    pub(crate) fn variable_hidden_elsewhere(&self, name: &QualifiedName) -> bool {
        self.variable_linkage(name)
            .is_some_and(|facts| facts.hidden_elsewhere)
    }

    fn variable_linkage(&self, name: &QualifiedName) -> Option<&LinkageFacts> {
        self.find_filed(
            &self.variable_linkages,
            name.get_namespace(),
            name.get_final_item(),
        )
    }

    /// The static data member bindgen generated as `name`, if it is one.
    pub(crate) fn static_data_member(&self, name: &QualifiedName) -> Option<&StaticDataMember> {
        self.find_filed(
            &self.static_data_members,
            name.get_namespace(),
            name.get_final_item(),
        )
    }

    /// The static data members bindgen reported for a class template, of every
    /// access. Empty for anything which is not one.
    pub(crate) fn template_static_data_members(
        &self,
        template: &QualifiedName,
    ) -> &[TemplateStaticDataMember] {
        self.template_static_data_members
            .get(template)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Whether `class` has a public static data member `cpp_name`, whose
    /// getter is an associated function of that name.
    pub(crate) fn has_public_static_data_member(
        &self,
        class: &QualifiedName,
        cpp_name: &str,
    ) -> bool {
        self.static_data_members
            .values()
            .flat_map(|filed| filed.0.iter().map(|(_, member)| member))
            .any(|member| member.is_public && member.class == *class && member.cpp_name == cpp_name)
    }

    /// Whether the variable at namespace scope bindgen generated as `name` is
    /// a static whose initializer clang evaluated, which may be `inline`.
    pub(crate) fn is_initialized_variable(&self, name: &QualifiedName) -> bool {
        self.find_filed(
            &self.initialized_variables,
            name.get_namespace(),
            name.get_final_item(),
        )
        .is_some()
    }

    /// What C++ says of the variable it calls `cpp_name` in `ns`, where it is
    /// one at namespace scope.
    pub(crate) fn namespace_variable(
        &self,
        ns: &Namespace,
        cpp_name: &str,
    ) -> Option<VariableFacts> {
        self.find_filed(&self.namespace_variables, ns, cpp_name)
            .copied()
    }

    /// The C++ names of the constants bindgen emitted in `ns` as
    /// `final_name`, in the order it emitted them.
    pub(crate) fn constant_cpp_names(&self, ns: &Namespace, final_name: &str) -> Vec<&str> {
        let Some(Placement { parent, through }) = self.mod_id_by_namespace(ns) else {
            return Vec::new();
        };
        self.constant_cpp_names
            .get(&NameAndParent {
                parent,
                name: final_name.to_string(),
            })
            .map(|filed| {
                filed
                    .exactly(&through)
                    .into_iter()
                    .map(String::as_str)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the variable bindgen generated as `name` is `thread_local`.
    pub(crate) fn is_thread_local_variable(&self, name: &QualifiedName) -> bool {
        self.static_data_member(name).map_or_else(
            || {
                self.find_filed(
                    &self.thread_local_variables,
                    name.get_namespace(),
                    name.get_final_item(),
                )
                .is_some()
            },
            |member| member.is_thread_local,
        )
    }

    /// The ref-qualifier C++ declared a member function with, where it wrote
    /// one.
    fn get_ref_qualifier(&self, name: &QualifiedName) -> Option<RefQualifier> {
        self.function_id(name)
            .and_then(|id| self.results.ref_qualifiers.get(&id).copied())
    }

    /// What a function says about the exceptions it allows. bindgen reports
    /// nothing for a function declared without a specification, which is what
    /// [`ExceptionSpecification::None`] says here.
    ///
    /// See [`resolve_exception_specification`] for the `noexcept(expr)` case.
    fn get_exception_specification(&self, name: &QualifiedName) -> ExceptionSpecification {
        self.function_id(name)
            .and_then(|id| self.results.exception_specifications.get(&id).copied())
            .map_or(ExceptionSpecification::None, |specifications| {
                resolve_exception_specification(
                    specifications,
                    self.exception_specifications_are_part_of_the_type,
                )
            })
    }

    /// What C++ wrote on the variable or constant bindgen generated as
    /// `generated`, whose C++ name is `cpp_name` where that is another; nothing
    /// where it wrote nothing. One at namespace scope is found by its C++
    /// name, which tells a keyword's escape from the one C++ spells that way;
    /// a static data member by the name bindgen generated it under, which
    /// its class keeps apart from any other.
    pub(crate) fn value_attributes(
        &self,
        generated: &QualifiedName,
        cpp_name: Option<&str>,
    ) -> AttributeFacts {
        let (map, name) = if self.static_data_member(generated).is_some() {
            (&self.variable_attributes, generated.get_final_item())
        } else {
            (
                &self.namespace_value_attributes,
                cpp_name.unwrap_or_else(|| generated.get_final_item()),
            )
        };
        self.find_filed(map, generated.get_namespace(), name)
            .cloned()
            .unwrap_or_default()
    }

    /// What C++ wrote on the struct, union, enum or alias `name`; nothing
    /// where bindgen reported nothing for it.
    pub(crate) fn type_attributes(&self, name: &QualifiedName) -> AttributeFacts {
        self.type_id(name)
            .and_then(|id| self.results.attribute_facts.get(&id).cloned())
            .unwrap_or_default()
    }

    /// What C++ wrote on the function `name`; nothing where bindgen reported
    /// nothing for it.
    pub(crate) fn function_attributes(&self, name: &QualifiedName) -> AttributeFacts {
        self.function_id(name)
            .and_then(|id| self.results.attribute_facts.get(&id).cloned())
            .unwrap_or_default()
    }

    fn get_deleted_or_defaulted(&self, name: &QualifiedName) -> Option<Explicitness> {
        self.function_id(name)
            .and_then(|id| self.results.explicitness.get(&id).copied())
    }

    /// `None` if bindgen did not report this item as an alias template, which
    /// includes every ordinary typedef.
    pub(crate) fn alias_template_params(
        &self,
        name: &QualifiedName,
    ) -> Option<AliasTemplateParams> {
        self.type_id(name)
            .and_then(|id| self.results.alias_templates.get(&id).copied())
    }

    /// What C++ wrote on each enumerator of the enum `name` with anything
    /// written on it, by the enumerator's C++ name.
    pub(crate) fn enumerator_attributes(
        &self,
        name: &QualifiedName,
    ) -> impl Iterator<Item = (&str, &AttributeFacts)> {
        self.type_id(name)
            .and_then(|id| self.results.enumerator_attributes.get(&id))
            .into_iter()
            .flatten()
            .map(|(name, facts)| (name.as_str(), facts))
    }

    /// What C++ wrote on each data member of the class `name` with anything
    /// written on it, by the member's Rust field name.
    pub(crate) fn data_member_attributes(
        &self,
        name: &QualifiedName,
    ) -> impl Iterator<Item = (&str, &AttributeFacts)> {
        self.type_id(name)
            .and_then(|id| self.results.data_member_attributes.get(&id))
            .into_iter()
            .flatten()
            .map(|(name, facts)| (name.as_str(), facts))
    }

    /// The C++ data members of a struct or union, in declaration order.
    pub(crate) fn data_members(&self, name: &QualifiedName) -> Option<&[DataMember]> {
        self.type_id(name)
            .and_then(|id| self.results.data_members.get(&id))
            .map(Vec::as_slice)
    }

    /// How the accessors of each bitfield of a struct or union read it.
    pub(crate) fn bitfield_accessors(&self, name: &QualifiedName) -> Option<&[BitfieldAccessor]> {
        self.type_id(name)
            .and_then(|id| self.results.bitfield_accessors.get(&id))
            .map(Vec::as_slice)
    }

    /// The size and alignment bindgen laid this type out to, which is what
    /// clang measured for it for all but a union whose members clang could not
    /// lay out. bindgen answers for one of those with the widest member it can
    /// measure, not rounded up to the alignment; a class template is the only
    /// shape which reaches that, and nothing asserts anything about one.
    ///
    /// `None` for a name bindgen reported no layout for: a forward
    /// declaration, a class template's own pattern, and anything which is not
    /// a struct, union or enum.
    pub(crate) fn get_layout(&self, name: &QualifiedName) -> Option<TypeLayout> {
        self.type_id(name)
            .and_then(|id| self.results.layouts.get(&id).copied())
    }

    /// The function and variable templates declared at namespace scope outside
    /// a system header, by their qualified C++ names.
    pub(crate) fn namespace_templates(&self) -> &[(String, NamespaceTemplateKind)] {
        &self.results.namespace_templates
    }

    /// Each named namespace declared outside a system header, empty or not,
    /// by its qualified C++ name.
    pub fn declared_namespaces(&self) -> impl Iterator<Item = &str> {
        self.results.declared_namespaces.iter().map(String::as_str)
    }

    /// The class template, or specialization of one, a class or enum is
    /// declared in where bindgen's name for it names no type in C++.
    pub(crate) fn template_membership(&self, name: &QualifiedName) -> Option<TemplateMembership> {
        let id = self.type_id(name)?;
        if self.results.classes_in_specializations.contains(&id) {
            return Some(TemplateMembership::ClassInSpecialization);
        }
        self.results
            .enum_template_contexts
            .get(&id)
            .map(|context| match context {
                EnumTemplateContext::ClassTemplate => TemplateMembership::EnumInClassTemplate,
                EnumTemplateContext::Specialization => TemplateMembership::EnumInSpecialization,
            })
    }

    pub(crate) fn discards_template_param(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.discards_template_param.contains(&id))
    }

    /// Whether C++ declared this enumeration `enum class` or `enum struct`.
    ///
    /// A scoped enumeration and an unscoped one generate the same Rust, so
    /// this is the only thing which tells them apart. `false` for an enum
    /// bindgen never reported, which is the safe answer: it says the
    /// enumerators may be members of the enclosing scope, which is what an
    /// unscoped enum's are.
    /// Whether the headers declare an enum by the last segment of this C++
    /// name, or an anonymous enum with an enumerator of it.
    pub(crate) fn declares_enum(&self, name: &str) -> bool {
        self.results.declared_enums.contains(unqualified(name))
            || self.results.anonymous_enumerators.contains(name)
    }

    pub(crate) fn is_scoped_enum(&self, name: &QualifiedName) -> bool {
        self.type_id(name)
            .is_some_and(|id| self.results.scoped_enums.contains(&id))
    }

    /// The underlying type of this enum, where bindgen wrote it out as one.
    /// This is what tells an enum bindgen wrote as a newtype struct from a
    /// struct.
    pub(crate) fn enum_representation(&self, name: &QualifiedName) -> Option<EnumRepresentation> {
        self.type_id(name)
            .and_then(|id| self.results.enum_representations.get(&id).copied())
    }

    /// The non-template comparison operators declared over this enum alone,
    /// which replace the built-in comparison of its values; `None` where
    /// nothing reported the enum, so nothing says.
    pub(crate) fn enum_comparison_operators(
        &self,
        name: &QualifiedName,
    ) -> Option<&[ComparisonOperator]> {
        let id = self.type_id(name)?;
        Some(
            self.results
                .enum_comparison_operators
                .get(&id)
                .map_or(&[], Vec::as_slice),
        )
    }

    /// The specializations of `std::hash`, `std::less` and `std::equal_to`
    /// which may apply to this enum, each once; `None` where nothing reported
    /// the enum, so nothing says.
    pub(crate) fn enum_functor_specializations(
        &self,
        name: &QualifiedName,
    ) -> Option<Vec<FunctorSpecialization>> {
        let id = self.type_id(name)?;
        let of_the_enum = self
            .results
            .enum_functor_specializations
            .get(&id)
            .into_iter()
            .flatten()
            .map(|&functor| FunctorSpecialization {
                functor,
                of_the_enum: true,
            });
        let unruled_out = self
            .results
            .unruled_out_functor_specializations
            .iter()
            .map(|&functor| FunctorSpecialization {
                functor,
                of_the_enum: false,
            });
        let mut specializations: Vec<FunctorSpecialization> = Vec::new();
        for specialization in of_the_enum.chain(unruled_out) {
            if !specializations.contains(&specialization) {
                specializations.push(specialization);
            }
        }
        Some(specializations)
    }

    /// Every base class bindgen reported for a type, including the ones it
    /// generates no field for: a base it finds zero-sized, and a virtual
    /// base, which the object reaches indirectly.
    ///
    /// `None` where bindgen reported nothing, which means either that the type
    /// has no bases or that it is one bindgen wrote no members for - an opaque
    /// type, which may have bases it describes nothing of.
    pub(crate) fn get_bases(&self, name: &QualifiedName) -> Option<&BaseClasses> {
        self.bases.get(name)
    }

    /// Whether a data member of the class sits at an offset its type's
    /// alignment does not divide (116-misaligned-data-member.patch).
    pub(crate) fn has_misaligned_data_member(&self, name: &QualifiedName) -> bool {
        self.misaligned_members.contains(name)
    }

    /// The bases bindgen reported for every class, as a graph, for readers
    /// that run before the POD analysis.
    pub(crate) const fn class_graph(&self) -> &ClassGraph {
        &self.class_graph
    }

    /// Every `using` bindgen reported.
    pub(crate) const fn usings(&self) -> &UsingIndex {
        &self.usings
    }

    /// The member functions bindgen reported for a class template: the ordinary
    /// members in declaration order, then the constructors, then the
    /// destructor. Empty for anything which is not one, and for a class
    /// template bindgen wrote no members of.
    pub(crate) fn template_member_functions(
        &self,
        name: &QualifiedName,
    ) -> &[TemplateMemberFunction] {
        self.template_member_functions
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Whether the program declares a partial or explicit specialization, or
    /// an explicit instantiation, of the class template `name`: where it does,
    /// a specialization known only by its arguments may have members of its
    /// own rather than `name`'s.
    pub(crate) fn is_specialized_template(&self, name: &QualifiedName) -> bool {
        self.specialized_templates.contains(name)
    }

    /// Whether the implicit instantiations of the class template `name` may
    /// differ in their special members, so that what `name` declares is no
    /// guide to one's: a member is specialized alone or has a `requires`
    /// clause.
    pub(crate) fn special_members_vary(&self, name: &QualifiedName) -> bool {
        self.varying_templates.contains(name)
    }

    /// Whether `unchecked` use of an implicit instantiation of the class
    /// template `name` may instantiate a definition which does not compile
    /// for its arguments, such as the body of a destructor `name` provides.
    pub(crate) fn may_not_compile(&self, name: &QualifiedName, unchecked: UncheckedUse) -> bool {
        self.unchecked_templates
            .get(name)
            .is_some_and(|uses| uses.contains(&unchecked))
    }

    /// The overloaded operators bindgen reported a class template declares
    /// friends, in declaration order, each with the signature a static member
    /// of that template would be reported with.
    pub(crate) fn template_friend_operators(
        &self,
        name: &QualifiedName,
    ) -> &[TemplateMemberFunction] {
        self.template_friend_operators
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The member function templates bindgen reported for a class, in
    /// declaration order. Empty for a class which declares none, and for one
    /// bindgen wrote nothing of.
    pub(crate) fn member_function_templates(
        &self,
        name: &QualifiedName,
    ) -> &[MemberFunctionTemplate] {
        self.member_function_templates
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The attributes on every member function `class` declares under `name`
    /// and on their parameters, and whether any is `consteval`. Nothing for a
    /// name it declares no member function under, and for a class bindgen
    /// wrote nothing of.
    pub(crate) fn member_address_facts(
        &self,
        class: &QualifiedName,
        name: &str,
    ) -> Option<&MemberAddressFacts> {
        self.member_attributes
            .get(class)
            .and_then(|members| members.get(name))
    }

    /// The conversion functions bindgen reported for a class, in declaration
    /// order. Empty for a class which declares none.
    pub(crate) fn conversion_functions(&self, name: &QualifiedName) -> &[ConversionFunction] {
        self.conversion_functions
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The call operators bindgen reported for a class, in declaration order.
    /// Empty for a class which declares none.
    pub(crate) fn call_operators(&self, name: &QualifiedName) -> &[CallOperator] {
        self.call_operators
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The comparison operators a class declares, as members or friends,
    /// which bindgen generated nothing for, with the access of each, in
    /// declaration order. `operator<=>` is always among them.
    pub(crate) fn ungenerated_comparison_operators(
        &self,
        name: &QualifiedName,
    ) -> &[(ComparisonOperator, Visibility)] {
        self.ungenerated_comparison_operators
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The overloaded operators other than comparisons a class declares, as
    /// members or friends, which bindgen generated nothing for, in
    /// declaration order.
    pub(crate) fn ungenerated_overloaded_operators(
        &self,
        name: &QualifiedName,
    ) -> &[UngeneratedOverloadedOperator] {
        self.ungenerated_overloaded_operators
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// What qualified lookup of `name` in `ns` finds. `ns` is a namespace
    /// as autocxx names it, which has no segment for an inline namespace: a
    /// declaration in one counts as a declaration in the namespace enclosing
    /// it, which is where lookup finds it.
    pub(crate) fn namespace_scope_name(&self, ns: &Namespace, name: &str) -> NamespaceScopeName {
        let key = (ns.iter().map(str::to_string).collect(), name.to_string());
        self.results
            .namespace_scope_names
            .get(&key)
            .cloned()
            .unwrap_or_default()
    }

    /// The macros the translation unit defines.
    pub(crate) const fn macros(&self) -> &MacroReplacements {
        &self.results.macros
    }
}

#[derive(Debug)]
pub struct AutocxxParseCallbacks {
    pub(crate) rebuild_dependency_recorder: Option<Box<dyn RebuildDependencyRecorder>>,
    pub(crate) results: Rc<RefCell<UnindexedParseCallbackResults>>,
}

impl AutocxxParseCallbacks {
    pub(crate) fn new(
        rebuild_dependency_recorder: Option<Box<dyn RebuildDependencyRecorder>>,
        results: Rc<RefCell<UnindexedParseCallbackResults>>,
    ) -> Self {
        Self {
            rebuild_dependency_recorder,
            results,
        }
    }
}

/// The types and using-declarations named like `name` which the scope C++
/// finds `name` in declares, itself or in its anonymous namespaces.
fn types_declared<'a>(
    declared_names: &'a HashMap<Namespace, Vec<DeclaredName>>,
    anonymous: &'a AnonymousNamespaces,
    name: &'a QualifiedName,
) -> impl Iterator<Item = &'a DeclaredName> {
    declared_names
        .iter()
        .filter(|(path, _)| anonymous.flattened(path) == *name.get_namespace())
        .flat_map(|(_, names)| names)
        .filter(|declared| {
            declared.name == name.get_final_item()
                && !matches!(declared.kind, DeclaredNameKind::Value)
        })
}

/// Whether the named scope of `name` declares a type of that name itself,
/// which C++ finds by it before what an anonymous namespace there declares.
/// At global scope autocxx refuses both.
fn declared_by_its_scope(
    declared_names: &HashMap<Namespace, Vec<DeclaredName>>,
    anonymous: &AnonymousNamespaces,
    name: &QualifiedName,
) -> bool {
    !name.get_namespace().is_empty()
        && types_declared(declared_names, anonymous, name)
            .any(|declared| declared.anonymous_namespaces.is_empty())
}

/// The name an `operator=` is indexed under: bindgen's, with a character no
/// Rust or C++ identifier has, so no member's name can be the same.
fn assignment_operator_key(bindgen_name: &str) -> String {
    format!("{bindgen_name}=")
}

impl UnwindSafe for AutocxxParseCallbacks {}

impl ParseCallbacks for AutocxxParseCallbacks {
    fn func_macro(&self, name: &str, value: &[&[u8]]) {
        // `name` is the macro's name with its parameter list, `F(a,b)`.
        let (name, parameters) = name.split_once('(').unwrap_or((name, ""));
        let parameters: Vec<&str> = parameters
            .trim_end_matches(')')
            .split(',')
            .map(str::trim)
            .filter(|parameter| !parameter.is_empty())
            .collect();
        let replacement: Vec<String> = value
            .iter()
            .map(|token| String::from_utf8_lossy(token).into_owned())
            .collect();
        self.results.borrow_mut().macros.note(
            name,
            Some(&parameters),
            replacement.iter().map(String::as_str),
        );
    }

    fn modify_macro(&self, name: &str, tokens: &mut Vec<Token>) {
        let replacement: Vec<String> = tokens
            .iter()
            .filter(|token| token.kind != TokenKind::Comment)
            .map(|token| String::from_utf8_lossy(&token.raw).into_owned())
            .collect();
        self.results
            .borrow_mut()
            .macros
            .note(name, None, replacement.iter().map(String::as_str));
    }

    fn is_known_pointer_alias(&self, name: &str) -> bool {
        is_va_list(&QualifiedName::new_from_cpp_name(name))
    }

    fn include_file(&self, filename: &str) {
        if let Some(rebuild_dependency_recorder) = &self.rebuild_dependency_recorder {
            rebuild_dependency_recorder.record_dependency(filename);
        }
    }

    fn generated_name_override(&self, item_info: ItemInfo<'_>) -> Option<String> {
        // We rename all functions in the original bindgen mod because
        // we will generate alternative implementations instead. We still need
        // to retain the functions so that we can detect them as we
        // parse the bindgen output.
        // For free functions, this isn't necessary: we simply avoid
        // adding a 'use bindgen::root::some_function' in the output
        // namespace. But for methods, we have no way to avoid conflicts
        // if we generate an alternative implementation of a method
        // with a given name.
        match item_info.kind {
            // bindgen tags `operator=` as an assignment operator only while
            // it still has that spelling, and the special member analysis
            // needs the tag. The parse phase makes no function of one.
            ItemKind::Function if item_info.name == "operator=" => None,
            ItemKind::Function => Some(format!("{}_bindgen_original", item_info.name)),
            _ => None,
        }
    }

    fn denote_cpp_name(
        &self,
        id: DiscoveredItemId,
        original_name: Option<&str>,
        namespace_mod: Option<DiscoveredItemId>,
    ) {
        let mut results = self.results.borrow_mut();
        if let Some(original_name) = original_name {
            // Kept as reported: a function's carries the rename
            // `generated_name_override` gave it, which
            // `ParseCallbackResults::get_fn_original_name` takes off.
            results
                .original_names
                .insert(id, CppOriginalName(original_name.to_string()));
        }
        if let Some(namespace_mod) = namespace_mod {
            results.mods_for_items.insert(id, namespace_mod);
        }
    }

    fn denote_anonymous_namespace(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().anonymous_mods.insert(id);
    }

    fn denote_hidden_class_name(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().hidden_class_names.insert(id);
    }

    fn denote_specialization_argument(
        &self,
        spelling: &str,
        facts: &mut dyn FnMut() -> Option<CppTypeFacts>,
    ) {
        crate::conversion::clang_type_text::observe_marker_argument(spelling, facts);
    }

    fn denote_declared_names(&self, id: DiscoveredItemId, names: &[DeclaredName]) {
        self.results
            .borrow_mut()
            .declared_names
            .insert(id, names.to_vec());
    }

    fn denote_virtualness(&self, id: DiscoveredItemId, virtualness: Virtualness) {
        self.results.borrow_mut().virtuals.insert(id, virtualness);
    }

    fn new_item_found(
        &self,
        id: DiscoveredItemId,
        item: DiscoveredItem,
        // Where in the headers the item was written. autocxx locates items by
        // name and parentage instead - see `ParseCallbackResults::id_by_name` -
        // so it has no use for this.
        _source_location: Option<&SourceLocation>,
    ) {
        match item {
            // Only a function is renamed - `generated_name_override` above
            // does it, and autocxx knows one by the name with the suffix taken
            // off again - so only a function's name is stripped here. Doing it
            // to a type would file a C++ class genuinely called
            // `Widget_bindgen_original` under `Widget`, where it would answer
            // lookups meant for a different class and, once bases are reported
            // by name, invent inheritance between the two.
            DiscoveredItem::Function { final_name } => {
                let stripped = strip_bindgen_original_suffix(&final_name);
                // Only `operator=` keeps its name (see
                // `generated_name_override`), which an ordinary member called
                // `operator_equals` would then share once stripped.
                let name = if stripped == final_name {
                    assignment_operator_key(&final_name)
                } else {
                    stripped
                };
                let mut results = self.results.borrow_mut();
                results.names.insert(
                    id,
                    ReportedName {
                        kind: NameKind::Function,
                        name,
                    },
                );
            }
            DiscoveredItem::Struct { final_name, .. }
            | DiscoveredItem::Enum { final_name, .. }
            | DiscoveredItem::Union { final_name, .. } => {
                let mut results = self.results.borrow_mut();
                results.names.insert(
                    id,
                    ReportedName {
                        kind: NameKind::Type,
                        name: final_name,
                    },
                );
            }
            DiscoveredItem::Alias {
                alias_name,
                alias_for,
            } => {
                let mut results = self.results.borrow_mut();
                results.names.insert(
                    id,
                    ReportedName {
                        kind: NameKind::Type,
                        name: alias_name,
                    },
                );
                results.aliases.insert(id, alias_for);
            }
            DiscoveredItem::Variable { final_name } => {
                self.results
                    .borrow_mut()
                    .variable_names
                    .insert(id, final_name);
            }
            DiscoveredItem::Constant { final_name } => {
                self.results
                    .borrow_mut()
                    .constant_names
                    .insert(id, final_name);
            }
            DiscoveredItem::Mod {
                final_name,
                parent_id,
            } => {
                let mut results = self.results.borrow_mut();
                results.names.insert(
                    id,
                    ReportedName {
                        kind: NameKind::Namespace,
                        name: final_name,
                    },
                );
                results.namespace_mods.insert(id);
                if let Some(parent_id) = parent_id {
                    results.mods_for_items.insert(id, parent_id);
                } else {
                    results.root_mod.replace(id);
                }
            }
            _ => {}
        }
    }

    fn denote_visibility(&self, id: DiscoveredItemId, visibility: Visibility) {
        if !matches!(visibility, Visibility::Public) {
            // Public is the default; no need to record
            self.results.borrow_mut().visibility.insert(id, visibility);
        }
    }

    fn denote_special_member(&self, id: DiscoveredItemId, kind: SpecialMemberKind) {
        self.results
            .borrow_mut()
            .special_member_kinds
            .insert(id, kind);
    }

    fn denote_explicit(&self, id: DiscoveredItemId, explicitness: Explicitness) {
        self.results
            .borrow_mut()
            .explicitness
            .insert(id, explicitness);
    }

    fn denote_method_kind(&self, id: DiscoveredItemId, kind: MethodKind) {
        self.results.borrow_mut().method_kinds.insert(id, kind);
    }

    fn denote_layout(&self, id: DiscoveredItemId, layout: TypeLayout) {
        self.results.borrow_mut().layouts.insert(id, layout);
    }

    fn denote_exception_specification(
        &self,
        id: DiscoveredItemId,
        specifications: ExceptionSpecifications,
    ) {
        self.results
            .borrow_mut()
            .exception_specifications
            .insert(id, specifications);
    }

    fn denote_explicit_object_member(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().explicit_object_members.insert(id);
    }

    fn denote_consteval_function(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().consteval_functions.insert(id);
    }

    fn denote_volatile_member(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().volatile_members.insert(id);
    }

    fn denote_final(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().finals.insert(id);
    }

    fn denote_misaligned_data_member(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().misaligned_members.insert(id);
    }

    fn denote_abstract(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().abstract_classes.insert(id);
    }

    fn denote_virtual_destructor(&self, id: DiscoveredItemId) {
        self.results
            .borrow_mut()
            .virtual_destructor_classes
            .insert(id);
    }

    fn denote_overridden_template_members(
        &self,
        id: DiscoveredItemId,
        members: &[OverriddenTemplateMember],
    ) {
        self.results
            .borrow_mut()
            .overridden_template_members
            .entry(id)
            .or_default()
            .extend(members.iter().map(|member| {
                OverriddenMember {
                    specialization: member
                        .specialization
                        .as_deref()
                        .map(SpecializationSpelling::new),
                    usr: member.usr.clone(),
                }
            }));
    }

    fn denote_class_in_specialization(&self, id: DiscoveredItemId) {
        self.results
            .borrow_mut()
            .classes_in_specializations
            .insert(id);
    }

    fn denote_default_arguments(&self, id: DiscoveredItemId, count: usize) {
        self.results
            .borrow_mut()
            .default_arguments
            .insert(id, count);
    }

    fn denote_parameter_names(&self, id: DiscoveredItemId, names: &[Option<String>]) {
        self.results
            .borrow_mut()
            .parameter_names
            .insert(id, names.to_vec());
    }

    fn denote_class_key(&self, id: DiscoveredItemId, class_key: ClassKey) {
        self.results.borrow_mut().class_keys.insert(id, class_key);
    }

    fn denote_linkage(&self, id: DiscoveredItemId, facts: LinkageFacts) {
        self.results.borrow_mut().linkages.insert(id, facts);
    }

    fn denote_template_static_data_member(
        &self,
        class: DiscoveredItemId,
        member: TemplateStaticDataMemberInfo<'_>,
    ) {
        self.results
            .borrow_mut()
            .template_static_data_members
            .entry(class)
            .or_default()
            .push(ReportedTemplateStaticDataMember {
                id: member.id,
                cpp_name: member.cpp_name.to_string(),
                is_public: member.is_public,
                is_const: member.is_const,
                // bindgen's own rendering of a type; one which does not parse
                // is one autocxx cannot write out, as one which differs
                // between instantiations is.
                ty: member.ty.and_then(|ty| syn::parse_str(ty).ok()),
            });
    }

    fn denote_static_data_member(&self, id: DiscoveredItemId, member: StaticDataMemberInfo<'_>) {
        self.results.borrow_mut().static_data_members.insert(
            id,
            ReportedStaticDataMember {
                class: member.class,
                final_name: member.final_name.to_string(),
                cpp_name: member.cpp_name.to_string(),
                is_public: member.is_public,
                is_const: member.is_const,
            },
        );
    }

    fn denote_namespace(&self, qualified_name: &str) {
        self.results
            .borrow_mut()
            .declared_namespaces
            .insert(qualified_name.to_string());
    }

    fn denote_namespace_template(&self, qualified_name: &str, kind: NamespaceTemplateKind) {
        self.results
            .borrow_mut()
            .namespace_templates
            .push((qualified_name.to_string(), kind));
    }

    fn denote_initialized_variable(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().initialized_variables.insert(id);
    }

    fn denote_ref_qualifier(&self, id: DiscoveredItemId, ref_qualifier: RefQualifier) {
        self.results
            .borrow_mut()
            .ref_qualifiers
            .insert(id, ref_qualifier);
    }

    fn denote_namespace_scope_overload_set_member(
        &self,
        member: NamespaceScopeOverloadSetMemberInfo<'_>,
    ) {
        let namespaces = member
            .namespaces
            .iter()
            .filter(|ns| !ns.is_inline)
            .filter_map(|ns| ns.name.clone())
            .collect();
        let mut results = self.results.borrow_mut();
        let facts = results
            .namespace_scope_names
            .entry((namespaces, member.name.to_string()))
            .or_default();
        facts.declarations += 1;
        facts.has_other_than_functions |= member.kind != OverloadSetMemberKind::Function;
        facts.in_unnamed_namespace |= member.namespaces.iter().any(|ns| ns.name.is_none());
        facts.attributes.merge(&member.facts.into());
        facts.has_consteval |= member.is_consteval;
    }

    fn denote_namespace_scope_using(&self, using: NamespaceScopeUsingInfo<'_>) {
        let namespace = using
            .namespaces
            .iter()
            .filter(|ns| !ns.is_inline)
            .filter_map(|ns| ns.name.clone())
            .collect();
        self.results
            .borrow_mut()
            .namespace_scope_usings
            .push(NamespaceScopeUsing {
                namespace,
                kind: using.kind,
                names: using.names.to_vec(),
                targets: using.targets.to_vec(),
            });
    }

    fn denote_found_through_namespace_scope_using(
        &self,
        found: FoundThroughNamespaceScopeUsingInfo<'_>,
    ) {
        self.results.borrow_mut().found_through_usings.insert(
            found.name.to_string(),
            FoundThroughUsing {
                declarations: found.declarations.to_vec(),
                enumerators: found.enumerators.to_vec(),
                ambiguous: found.ambiguous,
            },
        );
    }

    fn denote_using_declaration(&self, parent: DiscoveredItemId, using: UsingDeclarationInfo<'_>) {
        self.results
            .borrow_mut()
            .using_declarations
            .entry(parent)
            .or_default()
            .push(UsingDeclaration {
                name: using.name.to_string(),
                source_scope: using.source_scope.map(QualifiedName::new_from_cpp_name),
                written_scope: using.written_scope.map(ToString::to_string),
                specialization: using
                    .names_specialization
                    .then(|| using.specialization.map(SpecializationSpelling::new)),
                visibility: using.visibility,
            });
    }

    fn denote_enumerators_through_using(
        &self,
        class: DiscoveredItemId,
        using: EnumeratorsThroughUsingInfo<'_>,
    ) {
        self.results
            .borrow_mut()
            .enumerators_through_using
            .entry(class)
            .or_default()
            .push(ReportedEnumerators {
                enumeration: using.enumeration,
                enumerator: using.enumerator.map(ToString::to_string),
                enumerators: using.enumerators.to_vec(),
                written: using.written.map(ToString::to_string),
                visibility: using.visibility,
            });
    }

    fn denote_attributes(
        &self,
        id: DiscoveredItemId,
        attributes: &crate::vendored_bindgen::callbacks::AttributeFacts,
    ) {
        self.results
            .borrow_mut()
            .attribute_facts
            .insert(id, attributes.into());
    }

    fn denote_enumerator_attributes(
        &self,
        parent: DiscoveredItemId,
        name: &str,
        attributes: &crate::vendored_bindgen::callbacks::AttributeFacts,
    ) {
        self.results
            .borrow_mut()
            .enumerator_attributes
            .entry(parent)
            .or_default()
            .insert(name.to_owned(), attributes.into());
    }

    fn denote_alias_template(
        &self,
        id: DiscoveredItemId,
        declared_params: usize,
        type_params: usize,
    ) {
        self.results.borrow_mut().alias_templates.insert(
            id,
            AliasTemplateParams {
                declared: declared_params,
                type_params,
            },
        );
    }

    fn denote_discards_template_param(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().discards_template_param.insert(id);
    }

    fn enum_variant_name(
        &self,
        enum_name: Option<&str>,
        original_variant_name: &str,
        _variant_value: EnumVariantValue,
    ) -> Option<String> {
        let mut results = self.results.borrow_mut();
        // No C++ name holds `(`, and clang spells an anonymous enum
        // `(unnamed enum at ...)`.
        match enum_name {
            Some(name) if !name.contains('(') => {
                results.declared_enums.insert(unqualified(name).to_string());
            }
            _ => {
                results
                    .anonymous_enumerators
                    .insert(original_variant_name.to_string());
            }
        }
        None
    }

    fn denote_scoped_enum(&self, id: DiscoveredItemId) {
        self.results.borrow_mut().scoped_enums.insert(id);
    }

    fn denote_enum_template_context(&self, id: DiscoveredItemId, context: EnumTemplateContext) {
        self.results
            .borrow_mut()
            .enum_template_contexts
            .insert(id, context);
    }

    fn denote_member_type_exposed_through_using(
        &self,
        id: DiscoveredItemId,
        declaring_class: DiscoveredItemId,
    ) {
        self.results
            .borrow_mut()
            .exposed_member_types
            .insert(id, declaring_class);
    }

    fn denote_former_spelling(&self, id: DiscoveredItemId, spelling: &str) {
        self.results
            .borrow_mut()
            .former_spellings
            .insert(id, spelling.to_string());
    }

    fn denote_enum_representation(&self, id: DiscoveredItemId, representation: EnumRepresentation) {
        self.results
            .borrow_mut()
            .enum_representations
            .insert(id, representation);
    }

    fn denote_comparison_operator(
        &self,
        enumeration: DiscoveredItemId,
        operator: ComparisonOperatorInfo<'_>,
    ) {
        // `operator<(E, int)` loses to the built-in `operator<(E, E)`.
        if let [Some(left), Some(right)] = operator.parameters {
            if *left == enumeration && *right == enumeration {
                self.results
                    .borrow_mut()
                    .enum_comparison_operators
                    .entry(enumeration)
                    .or_default()
                    .push(operator.operator);
            }
        }
    }

    fn denote_standard_functor_specialization(
        &self,
        specialization: StandardFunctorSpecializationInfo,
    ) {
        let mut results = self.results.borrow_mut();
        match specialization.argument {
            SpecializedArgument::Enumeration(id) => results
                .enum_functor_specializations
                .entry(id)
                .or_default()
                .push(specialization.functor),
            // A specialization for `const E` is not the `std::less<E>`,
            // `std::hash<E>` or `std::equal_to<E>` a map keyed by `E` uses.
            SpecializedArgument::NotAnEnumeration
            | SpecializedArgument::QualifiedEnumeration(_) => {}
            _ => results
                .unruled_out_functor_specializations
                .push(specialization.functor),
        }
    }

    fn denote_base_class(&self, derived: DiscoveredItemId, base: BaseClassInfo<'_>) {
        if let Some(spelling) = base.instantiation.as_ref().and_then(|i| i.spelling) {
            crate::conversion::clang_type_text::observe(spelling);
        }
        self.results
            .borrow_mut()
            .bases
            .entry(derived)
            .or_default()
            .push(ReportedBase {
                base: base.base,
                is_virtual: matches!(base.kind, BaseKind::Virtual),
                is_public: matches!(base.visibility, Visibility::Public),
                instantiation: base
                    .instantiation
                    .map(|instantiation| ReportedInstantiation {
                        rendered: instantiation.rendered.map(str::to_owned),
                        spelling: instantiation.spelling.map(|spelling| {
                            SpecializationSpelling::new(&spelled_without_anonymous_namespaces(
                                spelling,
                            ))
                        }),
                        clang_spelling: instantiation.spelling.map(str::to_owned),
                        template: instantiation.template,
                        kind: instantiation.kind,
                    }),
                dependent: base
                    .field_name
                    .zip(base.dependent_spelling)
                    .map(|(field, spelling)| (field.to_owned(), spelling.to_owned())),
            });
    }

    fn denote_class_template_specialized(&self, template: DiscoveredItemId) {
        self.results
            .borrow_mut()
            .specialized_templates
            .insert(template);
    }

    fn denote_class_template_special_members_vary(&self, template: DiscoveredItemId) {
        self.results.borrow_mut().varying_templates.insert(template);
    }

    fn denote_class_template_use_unchecked(
        &self,
        template: DiscoveredItemId,
        unchecked: UncheckedUse,
    ) {
        self.results
            .borrow_mut()
            .unchecked_templates
            .entry(template)
            .or_default()
            .push(unchecked);
    }

    fn denote_template_member_function(
        &self,
        parent: DiscoveredItemId,
        member: TemplateMemberFunctionInfo<'_>,
    ) {
        let mut results = self.results.borrow_mut();
        let reported = if member.is_friend {
            &mut results.template_friend_operators
        } else {
            &mut results.template_member_functions
        };
        reported
            .entry(parent)
            .or_default()
            .push(TemplateMemberFunction {
                // bindgen reports the name under which it would have emitted
                // the function, which `generated_name_override` above renamed.
                name: strip_bindgen_original_suffix(member.name),
                operator: member.operator.map(TemplateMemberOperator::from_reported),
                kind: member.kind,
                is_const: member.is_const,
                visibility: member.visibility,
                special_member: member.special_member,
                explicitness: member.explicitness,
                attributes: member
                    .attributes
                    .map(AttributeFacts::from)
                    .unwrap_or_default(),
                ref_qualifier: member.ref_qualifier,
                explicit_object: member.explicit_object,
                is_consteval: member.is_consteval,
                is_volatile: member.is_volatile,
                signature: member.signature.map(|signature| TemplateMemberSignature {
                    arguments: signature.arguments.to_vec(),
                    return_type: signature.return_type.map(str::to_string),
                    is_variadic: signature.is_variadic,
                }),
                defaulted_parameters: member.defaulted_parameters,
                parameter_names: member.parameter_names.to_vec(),
                usr: member.usr.map(str::to_string),
                calling_convention: CallingConvention::from_name(member.calling_convention),
            });
    }

    fn denote_member_overload_set_member(
        &self,
        parent: DiscoveredItemId,
        member: MemberOverloadSetMemberInfo<'_>,
    ) {
        self.results
            .borrow_mut()
            .member_attributes
            .entry(parent)
            .or_default()
            .entry(member.name.to_string())
            .or_default()
            .add(&member.facts.into(), member.is_consteval);
    }

    fn denote_member_function_template(
        &self,
        parent: DiscoveredItemId,
        member: MemberFunctionTemplateInfo<'_>,
    ) {
        self.results
            .borrow_mut()
            .member_function_templates
            .entry(parent)
            .or_default()
            .push(MemberFunctionTemplate {
                name: member.name.to_string(),
                kind: member.kind,
                // `is_const` is reported and not kept: it says how a receiver
                // must be taken to call the member, and autocxx calls none of
                // them.
                visibility: member.visibility,
                template_parameters: member.template_parameters,
                is_deleted: member.is_deleted,
                callable_without_arguments: member.callable_without_arguments,
                takes_own_object: member.takes_own_object,
                may_be_constrained: member.may_be_constrained,
            });
    }

    fn denote_conversion_function(
        &self,
        parent: DiscoveredItemId,
        function: ConversionFunctionInfo<'_>,
    ) {
        crate::conversion::clang_type_text::observe(function.target_type);
        crate::conversion::clang_type_text::observe(function.canonical_target_type);
        let mut results = self.results.borrow_mut();
        if let Some(id) = function.function {
            results.conversion_function_methods.insert(
                id,
                ConversionTarget::new(
                    function.target_type.to_string(),
                    spelled_without_anonymous_namespaces(function.canonical_target_type),
                ),
            );
        }
        results
            .conversion_functions
            .entry(parent)
            .or_default()
            .push(ConversionFunction {
                target_type: function.target_type.to_string(),
                // `is_const` is reported and not kept: a generated method has
                // a receiver which says so, and a note does not need it.
                visibility: function.visibility,
                generated: function.function.is_some(),
            });
    }

    fn denote_comparison_function(&self, id: DiscoveredItemId, function: ComparisonFunction) {
        self.results
            .borrow_mut()
            .comparison_functions
            .insert(id, function);
    }

    fn denote_ungenerated_comparison_operator(
        &self,
        parent: DiscoveredItemId,
        operator: ComparisonOperator,
        visibility: Visibility,
    ) {
        self.results
            .borrow_mut()
            .ungenerated_comparison_operators
            .entry(parent)
            .or_default()
            .push((operator, visibility));
    }

    fn denote_overloaded_operator_function(
        &self,
        id: DiscoveredItemId,
        function: OverloadedOperatorFunction,
    ) {
        self.results
            .borrow_mut()
            .overloaded_operator_functions
            .insert(id, function);
    }

    fn denote_ungenerated_overloaded_operator(
        &self,
        parent: DiscoveredItemId,
        operator: UngeneratedOverloadedOperator,
    ) {
        self.results
            .borrow_mut()
            .ungenerated_overloaded_operators
            .entry(parent)
            .or_default()
            .push(operator);
    }

    fn denote_call_operator(&self, parent: DiscoveredItemId, operator: CallOperatorInfo) {
        let mut results = self.results.borrow_mut();
        if let Some(id) = operator.function {
            results.call_operator_methods.insert(id);
        }
        results
            .call_operators
            .entry(parent)
            .or_default()
            .push(CallOperator {
                parameters: operator.parameters,
                visibility: operator.visibility,
                generated: operator.function.is_some(),
            });
    }

    fn denote_bitfield_accessor(
        &self,
        parent: DiscoveredItemId,
        accessor: BitfieldAccessorInfo<'_>,
    ) {
        self.results
            .borrow_mut()
            .bitfield_accessors
            .entry(parent)
            .or_default()
            .push(BitfieldAccessor {
                cpp_name: accessor.cpp_name.to_string(),
                unit_field: accessor.unit_field.to_string(),
                offset_into_unit: accessor.offset_into_unit,
                width: accessor.width,
                sign_extends: accessor.sign_extends,
                value_size: accessor.value_size,
            });
    }

    fn denote_data_member(&self, parent: DiscoveredItemId, member: DataMemberInfo<'_>) {
        self.results
            .borrow_mut()
            .data_members
            .entry(parent)
            .or_default()
            .push(DataMember {
                name: member.name.map(str::to_string),
                cpp_name: member.cpp_name.map(str::to_string),
                is_public: member.is_public,
                is_const: member.is_const,
                is_volatile: member.is_volatile,
                is_bitfield: member.bitfield_width.is_some(),
                // bindgen answers `None` where it could not ask clang - a
                // member declared by a macro expansion - and its own
                // documentation says to read that as "assume the worst".
                has_default_member_initializer: member
                    .has_default_member_initializer
                    .unwrap_or(false),
                instantiated_template: member.instantiated_template.map(str::to_string),
                instantiation: member.instantiation,
                offset_bits: member.offset,
            });
        if let Some((name, attributes)) = member.name.zip(member.attributes) {
            self.results
                .borrow_mut()
                .data_member_attributes
                .entry(parent)
                .or_default()
                .insert(name.to_owned(), attributes.into());
        }
    }
}

/// `name` without any `enum ` keyword or qualifier before it.
fn unqualified(name: &str) -> &str {
    let name = name.strip_prefix("enum ").unwrap_or(name);
    name.rsplit("::").next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_exception_specification, AutocxxParseCallbacks, ClassKey, ComparisonOperator,
        ComparisonOperatorInfo, CppLinkage, DiscoveredItem, DiscoveredItemId, EnumTemplateContext,
        ExceptionSpecification, ExceptionSpecifications, Explicitness, FunctorSpecialization,
        LinkageFacts, ParseCallbackResults, ParseCallbacks, RefQualifier, SpecialMemberKind,
        SpecializedArgument, StandardFunctor, StandardFunctorSpecializationInfo,
        TemplateMembership, UnindexedParseCallbackResults, Virtualness, Visibility,
    };
    use crate::types::{Namespace, QualifiedName};
    use crate::vendored_bindgen::callbacks::{DeclaredName, DeclaredNameKind};
    use std::{cell::RefCell, rc::Rc};

    /// A module is an anonymous namespace where bindgen says so, whatever it
    /// is called; everything inside one is in it.
    #[test]
    fn anonymous_namespaces_are_known_by_the_fact_not_the_name() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let module = |id: usize, name: &str, parent: Option<usize>| {
            let id = DiscoveredItemId::new(id);
            let parent_id = parent.map(DiscoveredItemId::new);
            callbacks.new_item_found(
                id,
                DiscoveredItem::Mod {
                    final_name: name.to_string(),
                    parent_id,
                },
                None,
            );
            id
        };
        module(0, "root", None);
        let ns = module(1, "ns", Some(0));
        callbacks.denote_cpp_name(ns, Some("ns"), Some(DiscoveredItemId::new(0)));
        let anonymous = module(5, "_bindgen_mod_id_5", Some(1));
        callbacks.denote_cpp_name(anonymous, None, Some(ns));
        callbacks.denote_anonymous_namespace(anonymous);
        let named = module(7, "_bindgen_mod_id_7", Some(0));
        callbacks.denote_cpp_name(
            named,
            Some("_bindgen_mod_id_7"),
            Some(DiscoveredItemId::new(0)),
        );
        drop(callbacks);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        let anonymous = results.anonymous_namespaces();
        for (ns, expected) in [
            ("ns::_bindgen_mod_id_5", true),
            ("ns::_bindgen_mod_id_5::inner", false),
            ("ns", false),
            ("_bindgen_mod_id_7", false),
            ("_bindgen_mod_id_5", false),
        ] {
            assert_eq!(
                anonymous.is(&Namespace::from_user_input(ns)),
                expected,
                "{ns}"
            );
        }
    }

    /// Reports a module, a struct of a class key and a constant into
    /// `results`, as bindgen would.
    struct Reporter(AutocxxParseCallbacks);

    impl Reporter {
        fn module(
            &self,
            id: usize,
            name: &str,
            parent: usize,
            anonymous: bool,
        ) -> DiscoveredItemId {
            let id = DiscoveredItemId::new(id);
            let parent = DiscoveredItemId::new(parent);
            self.0.new_item_found(
                id,
                DiscoveredItem::Mod {
                    final_name: name.to_string(),
                    parent_id: Some(parent),
                },
                None,
            );
            self.0
                .denote_cpp_name(id, (!anonymous).then_some(name), Some(parent));
            if anonymous {
                self.0.denote_anonymous_namespace(id);
            }
            id
        }

        fn class(&self, id: usize, name: &str, parent: DiscoveredItemId, class_key: ClassKey) {
            let id = DiscoveredItemId::new(id);
            self.0.new_item_found(
                id,
                DiscoveredItem::Struct {
                    original_name: Some(name.to_string()),
                    final_name: name.to_string(),
                },
                None,
            );
            self.0.denote_cpp_name(id, Some(name), Some(parent));
            self.0.denote_class_key(id, class_key);
        }

        fn constant(&self, id: usize, rust_name: &str, cpp_name: &str, parent: DiscoveredItemId) {
            let id = DiscoveredItemId::new(id);
            self.0.new_item_found(
                id,
                DiscoveredItem::Constant {
                    final_name: rust_name.to_string(),
                },
                None,
            );
            self.0.denote_cpp_name(id, Some(cpp_name), Some(parent));
        }
    }

    /// Everything an anonymous namespace declares is filed in the scope
    /// enclosing it, and found by the name C++ gives it there as well as by
    /// bindgen's path through the module. Where the scope or another
    /// anonymous namespace there declares the same name, the name finds the
    /// scope's own declaration, or none, and bindgen's path still finds each.
    #[test]
    fn anonymous_namespace_items_are_filed_in_the_enclosing_scope() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let reporter = Reporter(AutocxxParseCallbacks::new(None, results.clone()));
        let root = DiscoveredItemId::new(0);
        reporter.0.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let anonymous = reporter.module(10, "_bindgen_mod_id_10", 0, true);
        let other = reporter.module(11, "_bindgen_mod_id_11", 0, true);
        let inner = reporter.module(12, "inner", 10, false);
        let nested = reporter.module(13, "_bindgen_mod_id_13", 10, true);
        reporter.class(1, "A", root, ClassKey::Struct);
        reporter.class(2, "A", anonymous, ClassKey::Class);
        reporter.class(3, "B", anonymous, ClassKey::Union);
        reporter.class(4, "C", anonymous, ClassKey::Struct);
        reporter.class(5, "C", other, ClassKey::Class);
        reporter.class(6, "D", inner, ClassKey::Union);
        reporter.class(7, "E", nested, ClassKey::Class);
        reporter.constant(20, "type_", "type_", root);
        reporter.constant(21, "type_", "type", anonymous);
        reporter.constant(22, "LIMIT", "LIMIT", other);
        reporter.constant(23, "LIMIT", "LIMIT", root);
        drop(reporter);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        let class_key = |name: &str| results.get_class_key(&QualifiedName::new_from_cpp_name(name));
        for (name, expected) in [
            ("A", Some(ClassKey::Struct)),
            ("_bindgen_mod_id_10::A", Some(ClassKey::Class)),
            ("B", Some(ClassKey::Union)),
            ("_bindgen_mod_id_10::B", Some(ClassKey::Union)),
            ("_bindgen_mod_id_11::B", None),
            ("C", None),
            ("_bindgen_mod_id_10::C", Some(ClassKey::Struct)),
            ("_bindgen_mod_id_11::C", Some(ClassKey::Class)),
            ("inner::D", Some(ClassKey::Union)),
            ("_bindgen_mod_id_10::inner::D", Some(ClassKey::Union)),
            ("E", Some(ClassKey::Class)),
            (
                "_bindgen_mod_id_10::_bindgen_mod_id_13::E",
                Some(ClassKey::Class),
            ),
            ("_bindgen_mod_id_13::E", None),
        ] {
            assert_eq!(class_key(name), expected, "{name}");
        }
        let constants = |ns: &str, name: &str| {
            let ns = if ns.is_empty() {
                Namespace::new()
            } else {
                Namespace::from_user_input(ns)
            };
            results
                .constant_cpp_names(&ns, name)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(constants("", "type_"), ["type_"]);
        assert_eq!(constants("_bindgen_mod_id_10", "type_"), ["type"]);
        assert_eq!(constants("", "LIMIT"), ["LIMIT"]);
        assert_eq!(constants("_bindgen_mod_id_11", "LIMIT"), ["LIMIT"]);
    }

    /// A class or enum of a specialization, and an enum of a class template,
    /// is a member of a template by what bindgen reported, whatever it is
    /// called; anything else is not.
    #[test]
    fn template_membership_is_what_bindgen_reported() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let reporter = Reporter(AutocxxParseCallbacks::new(None, results.clone()));
        let root = DiscoveredItemId::new(0);
        reporter.0.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        reporter.class(1, "Node", root, ClassKey::Struct);
        reporter
            .0
            .denote_class_in_specialization(DiscoveredItemId::new(1));
        reporter.class(2, "Plain", root, ClassKey::Struct);
        let enumeration = |id: usize, name: &str| {
            let id = DiscoveredItemId::new(id);
            reporter.0.new_item_found(
                id,
                DiscoveredItem::Enum {
                    final_name: name.to_string(),
                },
                None,
            );
            reporter.0.denote_cpp_name(id, Some(name), Some(root));
            id
        };
        let in_specialization = enumeration(3, "E");
        reporter
            .0
            .denote_enum_template_context(in_specialization, EnumTemplateContext::Specialization);
        let in_template = enumeration(4, "W_E");
        reporter
            .0
            .denote_enum_template_context(in_template, EnumTemplateContext::ClassTemplate);
        enumeration(5, "Colour");
        drop(reporter);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        for (name, expected) in [
            ("Node", Some(TemplateMembership::ClassInSpecialization)),
            ("Plain", None),
            ("E", Some(TemplateMembership::EnumInSpecialization)),
            ("W_E", Some(TemplateMembership::EnumInClassTemplate)),
            ("Colour", None),
        ] {
            assert_eq!(
                results.template_membership(&QualifiedName::new_from_cpp_name(name)),
                expected,
                "{name}"
            );
        }
    }

    /// A named namespace's own class is the one C++ finds by its name, so an
    /// anonymous namespace's class of that name gives it no internal linkage.
    #[test]
    fn a_class_hidden_by_its_scope_lends_its_name_no_internal_linkage() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let reporter = Reporter(AutocxxParseCallbacks::new(None, results.clone()));
        let root = DiscoveredItemId::new(0);
        reporter.0.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let n = reporter.module(10, "n", 0, false);
        let anonymous = reporter.module(11, "_bindgen_mod_id_11", 10, true);
        reporter.class(1, "Token", anonymous, ClassKey::Struct);
        reporter.class(2, "Only", anonymous, ClassKey::Struct);
        let declared = |name: &str, through: &[&str]| DeclaredName {
            name: name.to_string(),
            kind: DeclaredNameKind::Type,
            anonymous_namespaces: through.iter().map(ToString::to_string).collect(),
        };
        reporter.0.denote_declared_names(
            n,
            &[
                declared("Token", &[]),
                declared("Token", &["_bindgen_mod_id_11"]),
                declared("Only", &["_bindgen_mod_id_11"]),
            ],
        );
        drop(reporter);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        let token = QualifiedName::new_from_cpp_name("n::Token");
        let only = QualifiedName::new_from_cpp_name("n::Only");
        assert!(!results.has_internal_linkage(&token));
        assert!(!results.declares_type_in_anonymous_namespace(&token));
        assert!(results.has_internal_linkage(&only));
        assert!(results.declares_type_in_anonymous_namespace(&only));
    }

    /// Each anonymous namespace around a type is placed by the named
    /// namespaces outside it.
    #[test]
    fn anonymous_namespaces_enclosing_a_type_are_placed_among_the_named_ones() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let reporter = Reporter(AutocxxParseCallbacks::new(None, results.clone()));
        let root = DiscoveredItemId::new(0);
        reporter.0.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let global = reporter.module(10, "_bindgen_mod_id_10", 0, true);
        let n = reporter.module(11, "n", 0, false);
        let in_n = reporter.module(12, "_bindgen_mod_id_12", 11, true);
        let twice = reporter.module(13, "_bindgen_mod_id_13", 12, true);
        let m = reporter.module(14, "m", 12, false);
        reporter.class(1, "Plain", n, ClassKey::Struct);
        reporter.class(2, "G", global, ClassKey::Struct);
        reporter.class(3, "A", in_n, ClassKey::Struct);
        reporter.class(4, "B", twice, ClassKey::Struct);
        reporter.class(5, "C", m, ClassKey::Struct);
        drop(reporter);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        for (name, expected) in [
            ("n::Plain", vec![]),
            ("G", vec![0]),
            ("n::A", vec![1]),
            ("n::B", vec![1, 1]),
            ("n::m::C", vec![1]),
            ("n::Unreported", vec![]),
        ] {
            assert_eq!(
                results.anonymous_namespaces_enclosing(&QualifiedName::new_from_cpp_name(name)),
                expected,
                "{name}"
            );
        }
    }

    /// Only an operator whose two parameters are both the enum replaces its
    /// built-in comparison; an enum reported with none has none.
    #[test]
    fn enum_comparison_operators_keep_those_over_the_enum_alone() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let (e, f) = (DiscoveredItemId::new(1), DiscoveredItemId::new(2));
        for (id, name) in [(e, "E"), (f, "F")] {
            callbacks.new_item_found(
                id,
                DiscoveredItem::Enum {
                    final_name: name.to_string(),
                },
                None,
            );
            callbacks.denote_cpp_name(id, Some(name), Some(root));
        }
        for (operator, parameters) in [
            (ComparisonOperator::Less, [Some(e), Some(e)]),
            (ComparisonOperator::Greater, [Some(e), None]),
            (ComparisonOperator::ThreeWay, [Some(e), Some(f)]),
            (ComparisonOperator::Equal, [Some(e), Some(e)]),
        ] {
            callbacks.denote_comparison_operator(
                e,
                ComparisonOperatorInfo {
                    operator,
                    parameters: &parameters,
                },
            );
        }
        drop(callbacks);
        let results = Rc::try_unwrap(results).unwrap().into_inner().index(true);
        assert_eq!(
            results.enum_comparison_operators(&QualifiedName::new_from_cpp_name("E")),
            Some(&[ComparisonOperator::Less, ComparisonOperator::Equal][..])
        );
        assert_eq!(
            results.enum_comparison_operators(&QualifiedName::new_from_cpp_name("F")),
            Some(&[][..])
        );
        assert_eq!(
            results.enum_comparison_operators(&QualifiedName::new_from_cpp_name("G")),
            None
        );
    }

    /// Each overload answers with the ref-qualifier reported for it, found by
    /// the name autocxx knows it by; a function reported with none has none.
    #[test]
    fn ref_qualifiers_are_found_by_name() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let functions = [
            (1, "A_get", Some(RefQualifier::LValue)),
            (2, "A_get1", Some(RefQualifier::RValue)),
            (3, "A_plain", None),
        ];
        for (id, name, ref_qualifier) in functions {
            let id = DiscoveredItemId::new(id);
            callbacks.new_item_found(
                id,
                DiscoveredItem::Function {
                    final_name: format!("{name}_bindgen_original"),
                },
                None,
            );
            callbacks.denote_cpp_name(id, Some(name), Some(root));
            if let Some(ref_qualifier) = ref_qualifier {
                callbacks.denote_ref_qualifier(id, ref_qualifier);
            }
        }
        drop(callbacks);
        let results = Rc::try_unwrap(results).unwrap().into_inner().index(true);
        for (_, name, ref_qualifier) in functions {
            assert_eq!(
                results.get_ref_qualifier(&QualifiedName::new_from_cpp_name(name)),
                ref_qualifier,
                "{name}"
            );
        }
    }

    /// An `operator=`, the one function bindgen reports unrenamed, is found
    /// as one and never by name, so a member renamed to the same name once
    /// stripped answers for itself.
    #[test]
    fn assignment_operators_are_kept_apart_from_members_of_their_name() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let assignment = DiscoveredItemId::new(1);
        callbacks.new_item_found(
            assignment,
            DiscoveredItem::Function {
                final_name: "A_operator_equals".to_string(),
            },
            None,
        );
        callbacks.denote_cpp_name(assignment, Some("operator="), Some(root));
        callbacks.denote_special_member(assignment, SpecialMemberKind::AssignmentOperator);
        callbacks.denote_explicit(assignment, Explicitness::Defaulted);
        callbacks.denote_visibility(assignment, Visibility::Protected);
        let member = DiscoveredItemId::new(2);
        callbacks.new_item_found(
            member,
            DiscoveredItem::Function {
                final_name: "A_operator_equals_bindgen_original".to_string(),
            },
            None,
        );
        callbacks.denote_cpp_name(member, Some("operator_equals"), Some(root));
        drop(callbacks);
        let results = Rc::try_unwrap(results)
            .expect("the callbacks are dropped")
            .into_inner()
            .index(true);
        assert!(matches!(
            results.assignment_operator(&Namespace::new(), "A_operator_equals"),
            Some(super::AssignmentOperatorFacts {
                explicitness: Some(Explicitness::Defaulted),
                visibility: Visibility::Protected,
                is_virtual: false,
                ..
            })
        ));
        assert_eq!(
            results.special_member_kind(&QualifiedName::new_from_cpp_name("A_operator_equals")),
            None
        );
        assert_eq!(
            results
                .get_deleted_or_defaulted(&QualifiedName::new_from_cpp_name("A_operator_equals")),
            None
        );
    }

    /// A variable's linkage is found by its name and namespace, beside a type
    /// of the same name and a variable of the same name elsewhere; one
    /// reported with none has none.
    #[test]
    fn variable_linkages_are_found_by_name_and_namespace() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        let ns = DiscoveredItemId::new(1);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        callbacks.new_item_found(
            ns,
            DiscoveredItem::Mod {
                final_name: "ns".to_string(),
                parent_id: Some(root),
            },
            None,
        );
        let stat = DiscoveredItemId::new(2);
        callbacks.new_item_found(
            stat,
            DiscoveredItem::Struct {
                original_name: Some("stat".to_string()),
                final_name: "stat".to_string(),
            },
            None,
        );
        callbacks.denote_cpp_name(stat, Some("stat"), Some(root));
        for (id, parent, name, linkage) in [
            (3, root, "stat", Some(CppLinkage::External)),
            (4, ns, "stat", Some(CppLinkage::Internal)),
            (5, ns, "anon", Some(CppLinkage::UniqueExternal)),
            (6, root, "unreported", None),
        ] {
            let id = DiscoveredItemId::new(id);
            callbacks.new_item_found(
                id,
                DiscoveredItem::Variable {
                    final_name: name.to_string(),
                },
                None,
            );
            callbacks.denote_cpp_name(id, Some(name), Some(parent));
            if let Some(linkage) = linkage {
                callbacks.denote_linkage(
                    id,
                    LinkageFacts {
                        linkage,
                        is_thread_local: false,
                        hidden_elsewhere: false,
                        inline_without_definition: false,
                    },
                );
            }
        }
        drop(callbacks);
        let results = Rc::try_unwrap(results).unwrap().into_inner().index(true);
        for (name, linkage) in [
            ("stat", Some(CppLinkage::External)),
            ("ns::stat", Some(CppLinkage::Internal)),
            ("ns::anon", Some(CppLinkage::UniqueExternal)),
            ("unreported", None),
            ("ns::missing", None),
        ] {
            assert_eq!(
                results.get_variable_linkage(&QualifiedName::new_from_cpp_name(name)),
                linkage,
                "{name}"
            );
        }
        assert!(results
            .get_original_name(&QualifiedName::new_from_cpp_name("stat"))
            .is_some());
    }

    /// A type's class-key is found by its name even where a function of the
    /// same name hides it, which is when it is needed.
    #[test]
    fn class_keys_are_found_beside_a_function_of_the_same_name() {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        let (klass, function, plain) = (
            DiscoveredItemId::new(1),
            DiscoveredItemId::new(2),
            DiscoveredItemId::new(3),
        );
        for (id, name) in [(klass, "klass"), (plain, "plain")] {
            callbacks.new_item_found(
                id,
                DiscoveredItem::Struct {
                    original_name: Some(name.to_string()),
                    final_name: name.to_string(),
                },
                None,
            );
            callbacks.denote_cpp_name(id, Some(name), Some(root));
        }
        callbacks.denote_class_key(klass, ClassKey::Class);
        callbacks.denote_class_key(plain, ClassKey::Struct);
        callbacks.new_item_found(
            function,
            DiscoveredItem::Function {
                final_name: "klass_bindgen_original".to_string(),
            },
            None,
        );
        callbacks.denote_cpp_name(function, Some("klass"), Some(root));
        drop(callbacks);
        let results = Rc::try_unwrap(results).unwrap().into_inner().index(true);
        for (name, class_key) in [
            ("klass", Some(ClassKey::Class)),
            ("plain", Some(ClassKey::Struct)),
            ("missing", None),
        ] {
            assert_eq!(
                results.get_class_key(&QualifiedName::new_from_cpp_name(name)),
                class_key,
                "{name}"
            );
        }
    }

    /// `Outer::Inner`, flattened to `Outer_Inner`, and a function of that
    /// name each answer for themselves, whichever bindgen reported first.
    #[test]
    fn a_nested_type_and_a_function_of_its_flattened_name_keep_their_facts() {
        for type_first in [true, false] {
            let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
            let callbacks = AutocxxParseCallbacks::new(None, results.clone());
            let root = DiscoveredItemId::new(0);
            callbacks.new_item_found(
                root,
                DiscoveredItem::Mod {
                    final_name: "root".to_string(),
                    parent_id: None,
                },
                None,
            );
            let (nested, function) = (DiscoveredItemId::new(1), DiscoveredItemId::new(2));
            let report_type = || {
                callbacks.new_item_found(
                    nested,
                    DiscoveredItem::Struct {
                        original_name: Some("Inner".to_string()),
                        final_name: "Outer_Inner".to_string(),
                    },
                    None,
                );
                callbacks.denote_cpp_name(nested, Some("Outer::Inner"), Some(root));
                callbacks.denote_class_key(nested, ClassKey::Struct);
            };
            let report_function = || {
                callbacks.new_item_found(
                    function,
                    DiscoveredItem::Function {
                        final_name: "Outer_Inner_bindgen_original".to_string(),
                    },
                    None,
                );
                callbacks.denote_cpp_name(
                    function,
                    Some("Outer_Inner_bindgen_original"),
                    Some(root),
                );
                callbacks.denote_virtualness(function, Virtualness::Virtual);
            };
            if type_first {
                report_type();
                report_function();
            } else {
                report_function();
                report_type();
            }
            drop(callbacks);
            let results = Rc::try_unwrap(results)
                .expect("the callbacks were dropped")
                .into_inner()
                .index(true);
            let name = QualifiedName::new_from_cpp_name("Outer_Inner");
            assert_eq!(
                results
                    .get_original_name(&name)
                    .map(|cpp| cpp.for_validation().to_string()),
                Some("Outer::Inner".to_string())
            );
            assert_eq!(
                results
                    .get_fn_original_name(&name)
                    .map(|cpp| cpp.for_validation().to_string()),
                Some("Outer_Inner".to_string())
            );
            assert_eq!(results.get_class_key(&name), Some(ClassKey::Struct));
            assert!(matches!(
                results.get_virtualness(&name),
                Some(Virtualness::Virtual)
            ));
        }
    }

    /// Results naming the enums `E` and `F`, as 1 and 2, with `reports` of
    /// standard functor specializations.
    fn reporting_specializations(
        reports: &[(StandardFunctor, SpecializedArgument)],
    ) -> ParseCallbackResults {
        let results = Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let callbacks = AutocxxParseCallbacks::new(None, results.clone());
        let root = DiscoveredItemId::new(0);
        callbacks.new_item_found(
            root,
            DiscoveredItem::Mod {
                final_name: "root".to_string(),
                parent_id: None,
            },
            None,
        );
        for (id, name) in [(1, "E"), (2, "F")] {
            let id = DiscoveredItemId::new(id);
            callbacks.new_item_found(
                id,
                DiscoveredItem::Enum {
                    final_name: name.to_string(),
                },
                None,
            );
            callbacks.denote_cpp_name(id, Some(name), Some(root));
        }
        for &(functor, argument) in reports {
            callbacks.denote_standard_functor_specialization(StandardFunctorSpecializationInfo {
                functor,
                argument,
                is_partial: argument == SpecializedArgument::Unknown,
            });
        }
        drop(callbacks);
        Rc::try_unwrap(results).unwrap().into_inner().index(true)
    }

    /// A specialization reported for an enum applies to it alone, each once;
    /// one over no enumeration, or over the enum cv-qualified, to none; one
    /// over an unknown type to every enum.
    #[test]
    fn enum_functor_specializations_keep_those_which_may_apply() {
        let of_e = SpecializedArgument::Enumeration(DiscoveredItemId::new(1));
        let hash_of_e = FunctorSpecialization {
            functor: StandardFunctor::Hash,
            of_the_enum: true,
        };
        let e = QualifiedName::new_from_cpp_name("E");
        let f = QualifiedName::new_from_cpp_name("F");
        let results = reporting_specializations(&[
            (StandardFunctor::Hash, of_e),
            (StandardFunctor::Hash, of_e),
            (StandardFunctor::Less, SpecializedArgument::NotAnEnumeration),
            (
                StandardFunctor::Less,
                SpecializedArgument::QualifiedEnumeration(DiscoveredItemId::new(1)),
            ),
        ]);
        assert_eq!(
            results.enum_functor_specializations(&e),
            Some(vec![hash_of_e])
        );
        assert_eq!(results.enum_functor_specializations(&f), Some(vec![]));
        assert_eq!(
            results.enum_functor_specializations(&QualifiedName::new_from_cpp_name("G")),
            None
        );
        let unruled_out = FunctorSpecialization {
            functor: StandardFunctor::EqualTo,
            of_the_enum: false,
        };
        let results = reporting_specializations(&[
            (StandardFunctor::EqualTo, SpecializedArgument::Unknown),
            (StandardFunctor::Hash, of_e),
        ]);
        assert_eq!(
            results.enum_functor_specializations(&e),
            Some(vec![hash_of_e, unruled_out])
        );
        assert_eq!(
            results.enum_functor_specializations(&f),
            Some(vec![unruled_out])
        );
    }

    /// Callback results reporting one function with the given readings.
    fn results_reporting(specifications: ExceptionSpecifications) -> UnindexedParseCallbackResults {
        let mut results = UnindexedParseCallbackResults::with_only_a_root_mod();
        results
            .exception_specifications
            .insert(DiscoveredItemId::new(1), specifications);
        results
    }

    #[test]
    fn a_dropped_specification_overrules_the_reported_standard() {
        // A `noexcept` function whose canonical type has no specification can
        // only have come from a parse before C++17, so the resolution is
        // withdrawn whatever the reported standard said.
        for declared in [
            ExceptionSpecification::BasicNoexcept,
            ExceptionSpecification::DynamicNone,
            ExceptionSpecification::NoThrow,
        ] {
            let results = results_reporting(ExceptionSpecifications {
                declared,
                canonical: ExceptionSpecification::None,
            })
            .index(true);
            assert!(
                !results.exception_specifications_are_part_of_the_type,
                "{declared:?} dropped by the canonical type did not overrule the reported standard"
            );
        }
    }

    #[test]
    fn a_specification_the_canonical_type_kept_leaves_the_answer_alone() {
        let results = results_reporting(ExceptionSpecifications {
            declared: ExceptionSpecification::BasicNoexcept,
            canonical: ExceptionSpecification::BasicNoexcept,
        })
        .index(true);
        assert!(results.exception_specifications_are_part_of_the_type);
    }

    #[test]
    fn the_backstop_only_ever_takes_the_answer_away() {
        // It cannot conclude C++17 of a parse clang said was older:
        // a canonical type which kept a specification is not proof of anything
        // this needs, and the escape hatch has to stay an escape.
        let results = results_reporting(ExceptionSpecifications {
            declared: ExceptionSpecification::BasicNoexcept,
            canonical: ExceptionSpecification::BasicNoexcept,
        })
        .index(false);
        assert!(!results.exception_specifications_are_part_of_the_type);
    }

    /// What the two readings are for a function declared `noexcept(expr)`,
    /// parsed where the specification is part of the function type and where it
    /// is not. The C++14 column is what clang reports there for every function:
    /// no specification at all.
    fn computed(canonical: ExceptionSpecification) -> ExceptionSpecifications {
        ExceptionSpecifications {
            declared: ExceptionSpecification::ComputedNoexcept,
            canonical,
        }
    }

    #[test]
    fn a_resolved_conditional_specification_is_answered_from_the_type() {
        // `noexcept(true)`, and an operand clang evaluated to the same.
        assert_eq!(
            resolve_exception_specification(computed(ExceptionSpecification::BasicNoexcept), true),
            ExceptionSpecification::BasicNoexcept
        );
        // `noexcept(false)`: the specification allows every exception, which is
        // what a function declared without one allows.
        assert_eq!(
            resolve_exception_specification(computed(ExceptionSpecification::None), true),
            ExceptionSpecification::None
        );
    }

    #[test]
    fn a_dependent_conditional_specification_stays_unresolved() {
        // `noexcept(N > 0)` in a template clang has not instantiated: the
        // canonical type is as conditional as the declaration.
        assert_eq!(
            resolve_exception_specification(
                computed(ExceptionSpecification::ComputedNoexcept),
                true
            ),
            ExceptionSpecification::ComputedNoexcept
        );
    }

    #[test]
    fn a_pre_cpp17_parse_resolves_nothing() {
        // The canonical type carries no specification to read, so the
        // declaration's own kind stands - including where the canonical type
        // reports `None`, which there means "no specification is part of a
        // function type" and not "this function may throw".
        for canonical in [
            ExceptionSpecification::None,
            ExceptionSpecification::BasicNoexcept,
        ] {
            assert_eq!(
                resolve_exception_specification(computed(canonical), false),
                ExceptionSpecification::ComputedNoexcept
            );
        }
    }

    #[test]
    fn every_other_declared_kind_ignores_the_canonical_type() {
        // At a pre-C++17 parse every one of these has a canonical `None`, so
        // reading the canonical kind unconditionally would drop a `noexcept` a
        // consumer has to reproduce and leave it overriding a non-throwing
        // method with a throwing one. That does not compile, which is the loud
        // failure; the quiet one is the opposite - `noexcept` over a method
        // which may throw is legal and calls `std::terminate` if an exception
        // ever reaches it - and is why a conditional specification is read from
        // the canonical type only where the parse actually resolved it.
        for declared in [
            ExceptionSpecification::None,
            ExceptionSpecification::DynamicNone,
            ExceptionSpecification::Dynamic,
            ExceptionSpecification::MsAny,
            ExceptionSpecification::BasicNoexcept,
            ExceptionSpecification::Unevaluated,
            ExceptionSpecification::Uninstantiated,
            ExceptionSpecification::Unparsed,
            ExceptionSpecification::NoThrow,
        ] {
            for part_of_the_type in [false, true] {
                assert_eq!(
                    resolve_exception_specification(
                        ExceptionSpecifications {
                            declared,
                            canonical: ExceptionSpecification::None,
                        },
                        part_of_the_type
                    ),
                    declared,
                    "{declared:?} at part_of_the_type={part_of_the_type}"
                );
            }
        }
    }

    /// bindgen reports the root module only when it emits it, which it does
    /// not for a header it generated nothing from. Such results name nothing.
    #[test]
    fn results_without_a_root_module_name_nothing() {
        let results = UnindexedParseCallbackResults::default().index(true);
        let ns = Namespace::new().push("a".into());
        assert_eq!(results.namespace_spellings().cpp_path(&ns), "a");
        assert!(results
            .get_original_name(&QualifiedName::new_from_cpp_name("a::B"))
            .is_none());
    }

    /// A namespace is reported by its C++ name, with no module of its own.
    #[test]
    fn declared_namespaces_are_reported_with_no_module() {
        let mut unindexed = UnindexedParseCallbackResults::default();
        unindexed.declared_namespaces.insert("a::type".into());
        let results = unindexed.index(true);
        assert_eq!(
            results.declared_namespaces().collect::<Vec<_>>(),
            ["a::type"]
        );
        let ns = Namespace::new().push("a".into());
        assert_eq!(results.namespace_spellings().cpp_path(&ns), "a");
    }
}
