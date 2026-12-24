// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

mod bridge_name_tracker;
mod callbacks;
mod comparison_operators;
pub mod conversion_names;
mod default_arguments;
pub mod function_wrapper;
mod implicit_constructors;
mod instantiation_bases;
mod overload_ambiguity;
mod overloaded_operators;
pub use overload_ambiguity::AmbiguousSuperCall;
mod overload_tracker;
mod override_inherited;
pub use override_inherited::Grant as OverrideInheritedGrant;
mod signature_check;
mod std_container_elements;
mod subclass;
pub use signature_check::{
    CheckedPosition, DeclaredType, Position, SignatureCheck, SignatureCheckTarget,
};

use crate::conversion::access::{AccessGate, Reach};
use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::concrete_probe::ConcreteNames;
use crate::conversion::cpp_name::{ClangSpelling, CppName};
use crate::conversion::generated_names;
use crate::conversion::refusal::{pass_over, MemberNote, MemberNoteName, Note, Quiet};
use crate::conversion::std_kinds::StdKind;
use crate::vendored_bindgen::callbacks::Visibility as CppVisibility;
use crate::vendored_bindgen::callbacks::{
    Explicitness, MethodKind as CppMethodKind, SpecialMemberKind, Virtualness,
};
use crate::{
    conversion::{
        analysis::{
            fun::function_wrapper::{BridgePointer, CppFunctionKind},
            type_converter::{
                self, add_analysis, attach_deferred_holder_surfaces, TypeConversionContext,
                TypeConverter, UndestroyableMember,
            },
        },
        api::{
            is_this, ApiName, CanonicalTemplate, CastMutability, ConversionTarget, FuncToConvert,
            FunctionFacts, FunctionValueCpp, ImportedDefinition, NestedCppNames, NullPhase,
            ObjectParameter, Provenance, SpecialName, SubclassName, TraitImplSignature,
            TraitSynthesis, TypedefKind, UnsafetyNeeded,
        },
        apivec::ApiVec,
        convert_error::{ConvertErrorWithContext, ErrorContext, ErrorContextType},
        error_reporter::{convert_apis, report_any_error},
        parse::{
            closure_referent, is_signature_scalar, CppRefQualifier, FunctionPointerKind,
            FunctionSignature, ParamSignature, Passing, SignatureShape, SignatureTypeKind,
            UnsupportedSignature,
        },
        type_helpers::extract_pinned_mutable_reference_type,
        type_helpers::{
            cpp_array_element, denotes_cpp_array_behind_pointer, ptr_is_mut, type_is_reference,
            unwrap_const, unwrap_has_opaque,
        },
        using_index::{FollowSteps, Introduces, MemberImport, UsingDeclaration, UsingIndex},
        CppEffectiveName, CppOriginalName,
    },
    known_types::{known_types, CxxGenericType},
    minisyn::{minisynize_punctuated, FnArg},
    parse_callbacks::{
        comparison_operator_cpp_name, CallOperator, ConversionFunction, MemberFunctionTemplate,
        TemplateMemberFunction, TemplateMemberOperator, ASSIGNMENT_OPERATOR, CALL_OPERATOR,
    },
    types::validate_ident_ok_for_rust,
};
use indexmap::map::IndexMap as HashMap;
use indexmap::set::IndexSet as HashSet;
use std::ops::RangeInclusive;

use crate::cpp_operators::{
    is_postfix, overloaded_operator_cpp_name, overloaded_operator_rust_name,
    reflected_operator_rust_name, refused_operator, stream_operator_rust_name, CppOperator,
    OperatorRefusal, OperatorWithheld,
};
use crate::vendored_bindgen::callbacks::{
    ComparisonOperator, ExceptionSpecification, InstantiationKind, UngeneratedOperatorReason,
    UngeneratedOverloadedOperator,
};
use autocxx_parser::{
    BorrowSource, BorrowSourceMatch, ExternCppType, IncludeCppConfig, ThrowsDesignation,
    UnsafePolicy,
};
use function_wrapper::{
    ClosureGlue, ContextGlue, CppExceptionSpecification, CppFunction, CppFunctionBody, CppVariable,
    DeclaredCppType, InexactSignature, MemberSignature, NonMemberComparisonCall,
    NonMemberComparisonRefusal, OperatorCall, OperatorReceiver, PassObsField, ReturnQualifiers,
    TypeConversionPolicy, RECEIVER_ARG_NAME,
};
use itertools::Itertools;
use quote::{quote, ToTokens};
use syn::{
    parse_quote,
    punctuated::Punctuated,
    token::Comma,
    visit_mut::{visit_type_mut, VisitMut},
    Attribute, Ident, Pat, PatType, ReturnType, Type, TypePtr, TypeReference, Visibility,
};

use crate::{
    conversion::{
        api::{AnalysisPhase, Api, TypeKind},
        name_index::{self, Because, Entry, Kind, NameIndex, Origin, Phase, Scope},
        ConvertErrorFromCpp,
    },
    types::{is_std_function, make_ident, validate_ident_ok_for_cxx, Namespace, QualifiedName},
    ParseCallbackResults,
};

use self::{
    bridge_name_tracker::BridgeNameTracker,
    default_arguments::{count_of_arguments, GeneratedTypes, ParamIdentity},
    function_wrapper::{
        ForcedRustConversion, PointerCppConversion, PointerRustConversion, WholeCppConversion,
        WholeRustConversion,
    },
    implicit_constructors::{
        discard_deleted_defaulted_members, find_constructors_present,
        refuse_outranked_special_members, refuse_uncopyable_const_returns, ItemsFound,
        WhyNoConstructors,
    },
    overload_ambiguity::{refuse_ambiguous_overloads, ParamPassing},
    overload_tracker::{NotedMember, OverloadTracker},
    subclass::{
        create_subclass_constructor, create_subclass_fn_wrapper, create_subclass_function,
        create_subclass_trait_item, override_exception_specification,
    },
};

use super::{
    abstract_types::AbstractThroughInstantiation,
    cv_policy::{self, CvPosition, CvRefusal, CvShape, Decision, Object, RustForm},
    depth_first::HasFieldsAndBases,
    doc_label::make_doc_attrs,
    name_check::check_type_name,
    pod::{pod_safe_types, PodAnalysis, PodPhase},
    tdef::{concrete_type_aliases, instantiable_concrete_types, TypedefAnalysis},
    type_converter::Annotated,
};

/// What the table makes of the object a member function is called on: its
/// `const` is the `this` pointer's, and its `volatile` the function's own.
pub(super) const fn receiver_cell(is_const: bool, is_volatile: bool) -> Decision {
    cv_policy::decide(
        CvPosition::Receiver,
        CvShape::new(is_const, is_volatile, Object::Any),
    )
}

/// Whether a member function is refused for the object it is called on.
pub(super) const fn receiver_is_refused(is_volatile: bool) -> bool {
    matches!(
        receiver_cell(false, is_volatile),
        Decision::Refuse(CvRefusal::VolatileMemberFunction)
    )
}

/// A returned Rust reference with no input to borrow from, so with a
/// lifetime the caller chooses: what the caller has to promise depends on
/// whether it can mutate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnboundedReferenceReturn {
    Shared,
    Mutable,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum ReceiverMutability {
    Const,
    Mutable,
}

#[derive(Clone, Debug)]
pub enum MethodKind {
    Normal,
    Constructor { is_default: bool },
    Static,
    Virtual(ReceiverMutability),
    PureVirtual(ReceiverMutability),
}

#[derive(Clone, Debug)]
pub enum TraitMethodKind {
    CopyConstructor,
    MoveConstructor,
    Cast,
    Destructor,
    Alloc,
    Dealloc,
}

#[derive(Clone, Debug)]
pub struct TraitMethodDetails {
    pub(crate) trt: TraitImplSignature,
    pub(crate) avoid_self: bool,
    pub(crate) method_name: crate::minisyn::Ident,
    /// For traits, where we're trying to implement a specific existing
    /// interface, we may need to reorder the parameters to fit that
    /// interface.
    pub(crate) parameter_reordering: Option<Vec<usize>>,
}

#[derive(Clone, Debug)]
pub enum FnKind {
    Function,
    Method {
        method_kind: MethodKind,
        impl_for: QualifiedName,
    },
    TraitMethod {
        kind: TraitMethodKind,
        /// The name of the type T for which we're implementing a trait,
        /// though we may be actually implementing the trait for &mut T or
        /// similar, so we store more details of both the type and the
        /// method in `details`
        impl_for: QualifiedName,
        details: Box<TraitMethodDetails>,
    },
}

/// Strategy for ensuring that the final, callable, Rust name
/// is what the user originally expected.
#[derive(Clone, Debug)]

pub enum RustRenameStrategy {
    /// `cxx::bridge` name matches user expectations
    None,
    /// Even the `#[rust_name]` attribute would cause conflicts, and we need
    /// to use a 'use XYZ as ABC'
    RenameInOutputMod(crate::minisyn::Ident),
    /// This function requires us to generate a Rust function to do
    /// parameter conversion.
    RenameUsingWrapperFunction,
}

#[derive(Clone, Debug)]
pub struct FnAnalysis {
    /// The template, if a parameter or the return is a completed
    /// specialization by value, whatever else refused the function. Nothing generated from
    /// the function - an override, a `_super` helper - may take or return
    /// one; only the function's own wrapper returns one, as a
    /// `std::unique_ptr`.
    pub(crate) passes_specialization_by_value: Option<CanonicalTemplate>,
    /// The template, if a parameter or the return is a completed
    /// specialization by rvalue reference, which a subclass override would
    /// take by value.
    pub(crate) passes_specialization_by_rvalue_reference: Option<CanonicalTemplate>,
    /// Each entry in the `cxx::bridge` needs to have a unique name, even if
    /// (from the perspective of Rust and C++) things are in different
    /// namespaces/mods.
    pub(crate) cxxbridge_name: crate::minisyn::Ident,
    /// ... so record also the name under which we wish to expose it in Rust.
    pub(crate) rust_name: String,
    /// And also the name of the underlying C++ function if it differs
    /// from the `cxxbridge_name`.
    pub(crate) cpp_call_name: Option<CppOriginalName>,
    pub(crate) rust_rename_strategy: RustRenameStrategy,
    pub(crate) params: Punctuated<FnArg, Comma>,
    pub(crate) kind: FnKind,
    pub(crate) ret_type: crate::minisyn::ReturnType,
    pub(crate) param_details: Vec<ArgumentAnalysis>,
    pub(crate) ret_conversion: Option<TypeConversionPolicy>,
    /// Why nothing says which input the reference this returns borrows from,
    /// where nothing does: the references in the signature leave it open, and
    /// no `returns_borrow_from!` directive settled it.
    pub(crate) unsettled_reference_return: Option<ConvertErrorFromCpp>,
    /// Where the Rust reference this returns has no input to borrow from, so
    /// its lifetime is the caller's to choose: the function is `unsafe` and
    /// says what the caller promises.
    pub(crate) unbounded_reference_return: Option<UnboundedReferenceReturn>,
    /// Whether C++ declared the return type an lvalue reference, `T&` or
    /// `const T&`.
    pub(crate) returns_reference: bool,
    /// Whether C++ returns a value whose own type is `const`. A reference's
    /// `const` belongs to its referent.
    pub(crate) returns_const_value: bool,
    pub(crate) requires_unsafe: UnsafetyNeeded,
    pub(crate) vis: Visibility,
    pub(crate) cpp_wrapper: Option<CppFunction>,
    pub(crate) deps: HashSet<QualifiedName>,
    /// Some methods still need to be recorded because we want
    /// to (a) generate the ability to call superclasses, (b) create
    /// subclass entries for them. But we do not want to have them
    /// be externally callable.
    pub(crate) ignore_reason: Result<(), ConvertErrorWithContext>,
    /// Whether this can be called by external code. Not so for
    /// protected methods.
    pub(crate) externally_callable: bool,
    /// Whether we need to generate a Rust-side calling function
    pub(crate) rust_wrapper_needed: bool,
    /// Whether this function may throw C++ exceptions
    pub(crate) may_throw: bool,
    /// The `throws!` request naming this function, where one does rather
    /// than only a wildcard.
    pub(crate) named_throws_request: Option<String>,
    /// Where the Rust name is not the name C++ spells this function with, a
    /// doc attribute saying what C++ calls it and - for one of several
    /// overloads - which of them this is. Empty otherwise. See [`rename_doc`].
    pub(crate) rename_doc: Vec<Attribute>,
    /// The compile-time check of this function's map-typed positions, where
    /// one is made. See [`signature_check`].
    pub(crate) signature_check: Option<SignatureCheck>,
    /// This member function's type as a pointer to it is declared with, or why
    /// it has no exact spelling. See [`member_signature`].
    pub(crate) member_signature: Result<MemberSignature, InexactSignature>,
    /// The `callback!` requests naming this function, which hold it to
    /// binding with the closure they ask for.
    pub(crate) callback_requests: Vec<CallbackReach>,
    /// Where this is a static member a `using Base::foo;` brings in, how it
    /// is called on the importer.
    pub(crate) using_static: Option<StaticImport>,
}

/// A `callback!` request which reaches a function.
#[derive(Clone, Debug)]
pub(crate) struct CallbackReach {
    /// The request's position among the directives.
    pub(crate) request: usize,
    /// The name a diagnostic calls the function by.
    pub(crate) function: String,
    /// The C++ member it is: the base's for one a class inherits, which is
    /// the same function however many classes inherit it.
    pub(crate) declared: String,
}

#[derive(Clone, Debug)]
pub struct ArgumentAnalysis {
    pub(crate) conversion: TypeConversionPolicy,
    pub(crate) name: crate::minisyn::Pat,
    pub(crate) self_type: Option<(QualifiedName, ReceiverMutability)>,
    pub(crate) has_lifetime: bool,
    pub(crate) is_mutable_reference: bool,
    /// Whether a `returns_borrow_from!` directive says the reference this
    /// function returns points into this parameter, so the returned reference
    /// takes this one's lifetime and no other parameter's. At most one
    /// parameter of a function has it, but for an overloaded operator given no
    /// directive, whose every reference parameter has it.
    pub(crate) is_borrow_source: bool,
    pub(crate) deps: HashSet<QualifiedName>,
    pub(crate) requires_unsafe: UnsafetyNeeded,
    pub(crate) is_placement_return_destination: bool,
    /// Whether C++ wrote a `volatile` further in than this parameter's
    /// pointee - `volatile T* const*`, `volatile T* const&` - which the
    /// bridge's type for it leaves out. The type converter lets one through
    /// only where C++ will add the qualifier back by itself, and that is a
    /// conversion a call makes: it needs our own wrapper to be made in.
    has_buried_volatile: bool,
    /// How C++ declared this parameter, for telling overloads apart.
    passing: ParamPassing,
    /// This parameter's type as C++ spells it, for documentation. See
    /// [`TypeConverter::parameter_spelling`].
    cpp_spelling: Option<String>,
    /// This parameter's type as C++ declared it, where conversion kept enough
    /// to say. See [`TypeConverter::declared_cpp_type`].
    declared_cpp: Option<DeclaredCppType>,
    /// The type a signature check holds this parameter to, where it names a
    /// completed specialization.
    declared: Option<DeclaredType>,
    /// The class a comparison operator takes by value here, which the
    /// binding takes by `const` reference for C++ to copy into the
    /// parameter. See [`FnAnalyzer::copied_comparison_operand`].
    pub(crate) copied_class: Option<QualifiedName>,
}

impl ArgumentAnalysis {
    /// Whether C++ declared this parameter: neither the object parameter nor
    /// the destination autocxx adds for a returned value.
    pub(crate) const fn is_declared(&self) -> bool {
        self.self_type.is_none() && !self.is_placement_return_destination
    }
}

pub struct ReturnTypeAnalysis {
    rt: ReturnType,
    conversion: Option<TypeConversionPolicy>,
    was_reference: bool,
    was_mutable_reference: bool,
    /// Whether C++ declared this return an rvalue reference, `T&&`, which
    /// only the type converter can say for certain: written out it arrives as
    /// one of bindgen's markers, but behind a typedef it arrives as an
    /// ordinary path and the alias has to be resolved first.
    was_rvalue_reference: bool,
    /// Whether C++ qualified the return type itself `const`. That qualifier
    /// is part of the function's type, and cxx takes the address of every
    /// function it declares, so a `const int f()` declared to cxx as
    /// `-> c_int` is rejected by C++ at `int (*f$)() = ::f;`. Calling it
    /// through a wrapper of our own sidesteps that. See google/autocxx#1191.
    was_const: bool,
    /// Whether C++ qualified the return type itself `volatile`, which is the
    /// same problem as `was_const` and takes the same way out. The qualifier
    /// is spent once the value has been copied out of C++, so the wrapper
    /// returns the unqualified type and calls through.
    was_volatile: bool,
    /// Whether either qualifier has the function called through a wrapper
    /// returning the unqualified type.
    returned_by_wrapper: bool,
    /// Whether a value returned is a scalar - arithmetic, an enumeration or a
    /// pointer - which C++ copies out of a qualified result by reading it.
    is_scalar_value: bool,
    deps: HashSet<QualifiedName>,
    placement_param_needed: Option<(FnArg, ArgumentAnalysis)>,
    /// The type a signature check holds the return to, where it names a
    /// completed specialization.
    declared: Option<DeclaredType>,
    /// See [`CppFunction::returned_instantiation`].
    returned_instantiation: Option<DeclaredType>,
    /// The return type as C++ declared it, where conversion kept enough to
    /// say; `None` for `void` too.
    declared_cpp: Option<DeclaredCppType>,
}

impl Default for ReturnTypeAnalysis {
    fn default() -> Self {
        Self {
            rt: parse_quote! {},
            conversion: None,
            was_reference: false,
            was_mutable_reference: false,
            was_rvalue_reference: false,
            was_const: false,
            was_volatile: false,
            returned_by_wrapper: false,
            is_scalar_value: false,
            deps: HashSet::default(),
            placement_param_needed: None,
            declared: None,
            returned_instantiation: None,
            declared_cpp: None,
        }
    }
}

#[derive(std::fmt::Debug)]
pub struct PodAndConstructorAnalysis {
    pub(crate) pod: PodAnalysis,
    pub(crate) constructors: PublicConstructors,
}

/// What we've worked out about the superclass of a `subclass!()`ed type.
#[derive(std::fmt::Debug)]
pub struct SubclassAnalysis {
    /// Who C++ lets destroy a superclass instance, or `None` if we never
    /// found a destructor for it at all. A subclass may call a `protected`
    /// destructor, but only a `public` one lets anyone else - in particular
    /// `std::unique_ptr<Superclass>` - do so.
    pub(crate) superclass_destructor_visibility: Option<CppVisibility>,
    /// Whether that destructor is virtual, whether the superclass declares it
    /// or inherits it. A `std::unique_ptr<Superclass>` made from a peer owns a
    /// peer, never a plain superclass, so `delete`ing one runs the wrong
    /// destructor unless this is true. Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`],
    /// which is where inherited virtualness is worked out; this pass leaves it
    /// `false`.
    pub(crate) superclass_destructor_virtual: bool,
    /// The convention the superclass declares its virtual destructor with,
    /// which the peer's destructor, overriding it, has to repeat. Filled in
    /// with [`Self::superclass_destructor_virtual`].
    pub(crate) superclass_destructor_calling_convention: CallingConvention,
    /// A pure virtual method of the superclass which autocxx cannot generate
    /// an override for, if there is one. C++ will not create an object of a
    /// class which leaves a pure virtual method unimplemented, so there is no
    /// subclass to be had and the directive is refused.
    pub(crate) unoverridable_pure_virtual: Option<UnoverridablePureVirtual>,
    /// The override of each of the superclass's pure virtual methods which
    /// this subclass was given. One discarded later, for depending on a type
    /// autocxx could not generate, leaves the subclass abstract just the same.
    pub(crate) pure_virtual_overrides: Vec<PureVirtualOverride>,
    /// A virtual method of the superclass whose `_super` helper C++ cannot
    /// resolve, if there is one; the directive is refused.
    pub(crate) ambiguous_super_call: Option<AmbiguousSuperCall>,
    /// Each pure virtual method no override can be generated for, with the
    /// class declaring it: those of any class, and those this superclass
    /// inherits from a base where no override can stand for them. Why a pure
    /// virtual the superclass inherits unimplemented cannot be overridden. See
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`].
    pub(crate) inherited_unoverridable_pure_virtuals:
        Vec<(QualifiedName, UnoverridablePureVirtual)>,
    /// The bases, described for a note, through which C++ takes the
    /// superclass to be abstract where autocxx reads none of their members,
    /// so cannot name the pure virtual method an override is wanted for; the
    /// directive is refused. Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`].
    pub(crate) superclass_abstract_through_unread_bases: Vec<String>,
    /// Whether C++ declared the superclass `final`, which no class may derive
    /// from; the directive is refused.
    pub(crate) superclass_is_final: bool,
    /// Whether C++ declared the superclass's destructor `final`, which no
    /// class may derive from either; the directive is refused.
    pub(crate) superclass_destructor_final: bool,
    /// Whether the peer re-declares the superclass's assignment operators
    /// with a using-declaration: one of them is virtual, which the peer's
    /// implicit copy assignment operator would hide (GCC's
    /// `-Woverloaded-virtual`), and none is private, which the
    /// using-declaration could not name.
    pub(crate) superclass_assignment_using: bool,
    /// Why an `override_inherited!` directive naming the superclass cannot be
    /// obeyed, if one cannot.
    pub(crate) override_inherited_refusal: Option<ConvertErrorFromCpp>,
    /// The `override_inherited!` directives naming the superclass which
    /// function analysis obeyed, with the items made for each.
    pub(crate) override_inherited_grants: Vec<OverrideInheritedGrant>,
    /// The C++ names of the virtual methods the superclass inherits with an
    /// implementation which no `override_inherited!` directive names, and so
    /// stay C++'s.
    pub(crate) inherited_virtuals_left_out: Vec<String>,
    /// The virtual methods of the superclass, its own or inherited, which
    /// no Rust subclass may override and which the superclass implements, by
    /// Rust name, each with why. Pure virtual ones refuse the subclass instead.
    pub(crate) virtuals_not_overridable: Vec<(String, ConvertErrorFromCpp)>,
    /// The peer's upcasts to the superclass.
    pub(crate) upcasts: PeerUpcasts,
}

/// The names of a peer's upcasts to its superclass, `As_<superclass>` and
/// `As_<superclass>_mut`, each numbered past the names of virtual methods,
/// which the peer declares to override them.
#[derive(Clone, std::fmt::Debug)]
pub struct PeerUpcasts {
    pub as_ref: String,
    pub as_mut: String,
}

/// A generated override of a pure virtual method.
#[derive(Clone, std::fmt::Debug)]
pub struct PureVirtualOverride {
    /// The [`Api::RustSubclassFn`] which implements it.
    pub(crate) api: QualifiedName,
    /// What C++ calls the method.
    pub(crate) method: String,
    /// The class declaring the method: the superclass, or a base it inherits
    /// the method from.
    pub(crate) declared_by: QualifiedName,
}

/// A pure virtual method no Rust subclass can override, and why not.
#[derive(Clone, std::fmt::Debug)]
pub struct UnoverridablePureVirtual {
    /// What C++ calls the method.
    pub(crate) method: String,
    pub(crate) err: ConvertErrorFromCpp,
}

/// An analysis phase where we've analyzed each function, but
/// haven't yet determined which constructors/etc. belong to each type.
#[derive(std::fmt::Debug)]
pub struct FnPrePhase1;

impl AnalysisPhase for FnPrePhase1 {
    type TypedefAnalysis = TypedefAnalysis;
    type StructAnalysis = PodAnalysis;
    type FunAnalysis = FnAnalysis;
    type SubclassAnalysis = ();
}

/// An analysis phase where we've analyzed each function, and identified
/// what implicit constructors/destructors are present in each type.
#[derive(std::fmt::Debug)]
pub struct FnPrePhase2;

impl AnalysisPhase for FnPrePhase2 {
    type TypedefAnalysis = TypedefAnalysis;
    type StructAnalysis = PodAndConstructorAnalysis;
    type FunAnalysis = FnAnalysis;
    type SubclassAnalysis = ();
}

/// An analysis phase where we've additionally annotated each subclass with
/// its superclass's destructor visibility.
#[derive(std::fmt::Debug)]
pub struct FnPrePhase3;

impl AnalysisPhase for FnPrePhase3 {
    type TypedefAnalysis = TypedefAnalysis;
    type StructAnalysis = PodAndConstructorAnalysis;
    type FunAnalysis = FnAnalysis;
    type SubclassAnalysis = SubclassAnalysis;
}

#[derive(Debug)]
pub struct PodAndDepAnalysis {
    pub(crate) pod: PodAnalysis,
    pub(crate) constructor_and_allocator_deps: Vec<QualifiedName>,
    pub(crate) constructors: PublicConstructors,
}

/// Analysis phase after we've finished analyzing functions and determined
/// which constructors etc. belong to them.
#[derive(std::fmt::Debug)]
pub struct FnPhase;

/// Indicates which kinds of public constructors are known to exist for a type.
#[derive(Debug, Default, Clone)]
pub struct PublicConstructors {
    /// Whether anyone outside the class can certainly construct one from an
    /// rvalue of its own type: with the move constructor, or with a
    /// `T(const T&)` certain to exist where the class declares no move
    /// constructor.
    pub(crate) move_constructible: bool,
    /// Whether the member which moves one, or the destructor, is declared
    /// `[[deprecated]]`.
    pub(crate) moves_or_destroys_deprecated: bool,
    /// Whether anyone outside the class can destroy one of these.
    /// Beware: `false` also arises for the many types we never analyzed at
    /// all (generics, opaque types, types in anonymous namespaces, ...), so
    /// this may only be used to decide whether to *add* API surface.
    pub(crate) destructor: bool,
    /// Whether we positively established that nobody outside the class may
    /// destroy one of these, because the destructor is private, protected,
    /// deleted, or implicitly deleted by a base or member. Unlike
    /// [`Self::destructor`] this is never set for types we didn't analyze,
    /// so it is safe to use it to *remove* API surface.
    /// See <https://github.com/google/autocxx/issues/829>.
    pub(crate) destructor_inaccessible: bool,
    /// Whether the destructor is deleted, explicitly or implicitly, so that
    /// nobody may call it: unlike an inaccessible one, not even a friend.
    pub(crate) destructor_deleted: bool,
    /// Why C++'s rules withheld each of the constructors we'd otherwise have
    /// offered, where we know and it's worth saying. Purely for documenting
    /// the absence to whoever reads the bindings; nothing is generated from
    /// it. See <https://github.com/google/autocxx/issues/1034>.
    pub(crate) why_no_constructors: WhyNoConstructors,
    /// Whether we left this type without a destructor - and so without an
    /// `impl Drop` - because we worked out that C++ destroys one trivially.
    /// The generated C++ has to say so out loud: see
    /// [`crate::conversion::codegen_cpp::CppCodeGenerator::generate_trivial_destructor_assertion`].
    pub(crate) destructor_omitted_as_trivial: bool,
    /// Whether the class is abstract and no virtual destructor was found for
    /// it, declared or inherited. No object of an abstract class exists, so
    /// every pointer to one points at some derived object; if the destructor
    /// is not virtual, `delete` through that pointer runs the wrong one, which
    /// is undefined behaviour and which clang and cl both diagnose.
    ///
    /// "Not found" rather than "not virtual": a base which was never analyzed,
    /// because it is off the allowlist or because bindgen could not name it,
    /// could be carrying the `virtual` we are looking for. Withdrawing is the
    /// safe direction either way - the compiler refuses the generated code in
    /// the first case and would have accepted it in the second - and what is
    /// generated from this says which of the two it knows.
    ///
    /// Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`],
    /// which is where abstractness and destructor virtualness are both worked
    /// out; `from_items_found` leaves it `false`.
    pub(crate) abstract_without_virtual_destructor: bool,
    /// Why the class is abstract, where C++ takes it to be through a class
    /// template specialization among its bases. Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`].
    pub(crate) abstract_through_instantiation: Option<AbstractThroughInstantiation>,
    /// Whether the class has virtual functions, a public destructor and no
    /// virtual destructor found for it, and Rust may come to own an object
    /// of a derived class through it: a derived class has an upcast to it,
    /// or a bound function passes or returns it in a `UniquePtr`. Deleting
    /// such an object through it does not run the derived class's destructor
    /// where the destructor really is not virtual. Only explained; nothing is
    /// withheld. Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`].
    pub(crate) polymorphic_without_virtual_destructor: bool,
    /// Where that is set, the bases, described for a note, whose members
    /// autocxx does not read and which may give the class a virtual
    /// destructor. Filled in by
    /// [`crate::conversion::analysis::abstract_types::mark_types_abstract`].
    pub(crate) destructor_unread_bases: Vec<String>,
    /// Set where destroying one of these is C++ a compiler will not accept:
    /// the class holds by value a template instantiation built on a type
    /// nothing defines, and declares no destructor of its own, so destroying
    /// one is where C++ writes the destructor which destroys that member. See
    /// [`ConvertErrorFromCpp::MemberOfInstantiationOnIncompleteType`], which
    /// is what the positions refusing it say.
    pub(crate) undestroyable_member: Option<UndestroyableMember>,
}

impl PublicConstructors {
    /// `implicit_withdrawn` where `block_constructors!` names the class: a
    /// move then has to be one the class declares.
    fn from_items_found(
        items_found: &ItemsFound,
        destructor_omitted_as_trivial: bool,
        undestroyable_member: Option<UndestroyableMember>,
        implicit_withdrawn: bool,
    ) -> Self {
        Self {
            move_constructible: items_found.move_constructible
                && (!implicit_withdrawn || items_found.moves_by_a_declared_constructor()),
            moves_or_destroys_deprecated: items_found.moves_or_destroys_deprecated,
            destructor: items_found.destructor.callable_any(),
            destructor_inaccessible: !items_found.destructor.callable_any(),
            destructor_deleted: items_found.destructor.is_deleted(),
            why_no_constructors: items_found.why_no_constructors.clone(),
            destructor_omitted_as_trivial,
            abstract_without_virtual_destructor: false,
            abstract_through_instantiation: None,
            polymorphic_without_virtual_destructor: false,
            destructor_unread_bases: Vec::new(),
            undestroyable_member,
        }
    }

    /// Whether cxx's `CxxVector` support compiles for a class of kind `kind`
    /// with these members. Its C++ moves elements into and out of the
    /// vector, by `std::move` so that a `T(const T&)` serves too, and destroys
    /// them, warning where either is deprecated. No element of an abstract
    /// class exists.
    pub(crate) fn vector_element(&self, kind: TypeKind) -> bool {
        self.move_constructible
            && !self.moves_or_destroys_deprecated
            && self.destructor
            && !self.abstract_without_virtual_destructor
            && self.undestroyable_member.is_none()
            && kind != TypeKind::Abstract
    }
}

impl AnalysisPhase for FnPhase {
    type TypedefAnalysis = TypedefAnalysis;
    type StructAnalysis = PodAndDepAnalysis;
    type FunAnalysis = FnAnalysis;
    type SubclassAnalysis = SubclassAnalysis;
}

/// Whether to allow highly optimized calls because this is a simple Rust->C++ call,
/// or to use a simpler set of policies because this is a subclass call where
/// we may have C++->Rust->C++ etc.
#[derive(Copy, Clone)]
enum TypeConversionSophistication {
    Regular,
    SimpleForSubclasses,
}

/// A `std::function` signature as Rust sees it. See
/// [`FnAnalyzer::convert_signature`].
struct ConvertedSignature {
    params: Vec<crate::minisyn::Type>,
    /// `None` for `void`.
    ret: Option<crate::minisyn::Type>,
    /// `std::function<R(Args...)>`, where C++ can spell every type.
    cpp: Option<String>,
    /// The same signature's types, from which generated C++ spells it.
    declared: Option<FunctionValueCpp>,
    deps: HashSet<QualifiedName>,
    /// The same for every spelling of one signature in Rust.
    key: String,
    /// The same for every spelling of one signature in C++: `int(int)` and
    /// `int32_t(int32_t)` where `int32_t` is `int`, which Rust spells apart.
    identity: String,
}

/// What `call` on a function value type takes and returns, as bindgen wrote
/// it: every type from the root.
#[derive(Clone)]
struct FunctionValueSignature {
    params: Vec<crate::minisyn::Type>,
    ret: Option<crate::minisyn::Type>,
}

/// The names function analysis gives out, and those it settles concrete types
/// by.
pub struct Naming<'a> {
    pub concrete: &'a ConcreteNames,
    pub index: &'a mut NameIndex,
}

pub struct FnAnalyzer<'a> {
    unsafe_policy: &'a UnsafePolicy,
    extra_apis: ApiVec<NullPhase>,
    type_converter: TypeConverter<'a>,
    bridge_name_tracker: BridgeNameTracker,
    pod_safe_types: HashSet<QualifiedName>,
    moveit_safe_types: HashSet<QualifiedName>,
    /// Instantiations another block names, which this block imports.
    imported_instantiations: HashSet<QualifiedName>,
    config: &'a IncludeCppConfig,
    /// Every name the conversion gives out.
    names: &'a mut NameIndex,
    overloads: OverloadTracker,
    subclasses_by_superclass: HashMap<QualifiedName, Vec<SubclassName>>,
    nested_type_name_map: HashMap<QualifiedName, String>,
    nested_cpp_names: NestedCppNames<'a>,
    generic_types: HashSet<QualifiedName>,
    /// The template instantiations the user declared `instantiable!`. No
    /// allowlist directive can name one, so the allowlist check on methods
    /// exempts them - see `analyze_foreign_fn`.
    instantiable_concrete_types: HashSet<QualifiedName>,
    /// For each template instantiation, the typedefs naming it, under which a
    /// `throws!` may designate its members.
    concrete_type_aliases: HashMap<QualifiedName, Vec<QualifiedName>>,
    existing_superclass_trait_api_names: HashSet<QualifiedName>,
    /// The key each superclass trait item is filed under, by the key it
    /// asks for: see [`Self::superclass_trait_item_key`].
    superclass_trait_item_keys: HashMap<QualifiedName, QualifiedName>,
    /// The key each member of an `instantiable!` instantiation is filed
    /// under, by position among its class template's members. See
    /// [`instantiation_bases::instantiation_member_idents`].
    instantiation_member_idents: HashMap<QualifiedName, Vec<Option<String>>>,
    /// For each class, the first pure virtual method it declares which a Rust
    /// subclass could not be given an override for. Recorded for every class,
    /// subclassed or not, and handed to each `subclass!` of one by
    /// [`Self::add_subclass_constructors`].
    unoverridable_pure_virtuals: HashMap<QualifiedName, UnoverridablePureVirtual>,
    /// Every pure virtual method no override can be generated for, with the
    /// class declaring it, for subclasses of classes inheriting one.
    all_unoverridable_pure_virtuals: Vec<(QualifiedName, UnoverridablePureVirtual)>,
    /// By superclass, a virtual method whose `_super` helper C++ cannot
    /// resolve.
    ambiguous_super_calls: HashMap<QualifiedName, AmbiguousSuperCall>,
    /// The template, if a type converted since this was last cleared is a
    /// completed specialization by value. See [`Self::convert_boxed_type`].
    specialization_by_value: Option<CanonicalTemplate>,
    /// The same for a completed specialization by rvalue reference.
    specialization_by_rvalue_reference: Option<CanonicalTemplate>,
    /// The variable the function being analyzed reads or writes, if it is
    /// one of a function pointer variable's accessors.
    accessed_variable: Option<CppVariable>,
    /// The `_super` helpers made for each virtual method, each with the
    /// superclass whose peer class calls it.
    super_helpers: HashMap<QualifiedName, Vec<(QualifiedName, QualifiedName)>>,
    /// For each superclass, the pure virtual methods it inherits from a base
    /// which no override can be generated for, with the class declaring each.
    inherited_override_refusals:
        HashMap<QualifiedName, Vec<(QualifiedName, UnoverridablePureVirtual)>>,
    /// For each superclass, the Rust names of the virtual methods it inherits
    /// which its Rust subclasses were given overrides of.
    inherited_virtual_overrides: HashMap<QualifiedName, HashSet<String>>,
    /// For each superclass, why an `override_inherited!` directive naming it
    /// cannot be obeyed.
    override_inherited_refusals: HashMap<QualifiedName, ConvertErrorFromCpp>,
    /// For each superclass, its implemented virtual methods no Rust subclass
    /// may override: see [`SubclassAnalysis::virtuals_not_overridable`].
    virtuals_not_overridable: HashMap<QualifiedName, Vec<(String, ConvertErrorFromCpp)>>,
    /// For each superclass, the `override_inherited!` directives obeyed, with
    /// the items made for each.
    override_inherited_grants: HashMap<QualifiedName, Vec<override_inherited::Grant>>,
    /// For each superclass, the C++ names of the virtual methods with an
    /// implementation it inherits which no directive asked to override.
    inherited_virtuals_left_out: HashMap<QualifiedName, HashSet<String>>,
    /// The holder of each closure signature met so far, by the signature's
    /// converted types. See [`ClosureGlue`].
    closure_holders: HashMap<String, String>,
    /// Each function value type made so far, with what its `call` takes and
    /// returns. See [`Self::function_value_type`].
    function_value_types: HashMap<QualifiedName, FunctionValueSignature>,
    /// The function value types made for function pointer signatures, each
    /// with the first such signature: each gets `from_function_pointer`.
    function_pointer_adapters: HashMap<QualifiedName, FunctionSignature>,
    /// The type a `concrete!` directive names for a `std::function`
    /// signature, by [`ConvertedSignature::identity`].
    function_type_directives: HashMap<String, QualifiedName>,
    /// Each function value type made so far, by
    /// [`ConvertedSignature::identity`].
    function_types_by_identity: HashMap<String, QualifiedName>,
    /// For each subclass, the overrides it was given of pure virtual methods.
    pure_virtual_overrides: HashMap<QualifiedName, Vec<PureVirtualOverride>>,
    /// For each class named as the source of a `using Base::foo;`, the classes
    /// which wrote one and the name each imported. Keyed on the base because
    /// that is where the member's signature is, and a member is only visible
    /// here when it is analyzed.
    using_declarations_by_base: HashMap<QualifiedName, Vec<MemberImport>>,
    /// The base each member imported by a `using Base::foo;` without a call
    /// through that base came from, by the import's name. A `throws!` naming
    /// the member on the base designates the import too.
    using_declared_bases: HashMap<QualifiedName, QualifiedName>,
    /// The C++ spelling of the base each member of an overload set imported
    /// by a `using Base::foo;` and called by name came from, by the import's
    /// name, which its doc comment names.
    using_declared_overloads: HashMap<QualifiedName, ClangSpelling>,
    /// How each static member a `using Base::foo;` brings in is called on
    /// the importer, by the import's name.
    using_declared_statics: HashMap<QualifiedName, StaticImport>,
    /// Every class's base classes, for the two passes which have to answer
    /// what a name means when it is looked up in a derived class.
    ancestry: HashMap<QualifiedName, Ancestry>,
    /// The enumerations C++ declared `enum class` or `enum struct`, whose
    /// enumerators are members of the enumeration rather than of the class it
    /// is nested in.
    scoped_enums: HashSet<QualifiedName>,
    /// Every enumeration, scoped or not. An enum is a scalar, which is what
    /// decides whether a `volatile` value of it can be copied out of C++.
    enums: HashSet<QualifiedName>,
    /// The enums whose Rust type holds every value C++ may store in one,
    /// which a closure may take and return by value and by `const`
    /// reference.
    enums_holding_every_value: HashSet<QualifiedName>,
    /// The classes a closure may be handed a `const` reference to: see
    /// [`Self::check_closure_referent`].
    closure_referent_classes: HashSet<QualifiedName>,
    /// For each class template some concrete instantiation in these APIs
    /// instantiates, the member functions bindgen reported for it. Keyed on the
    /// template, because that is the only thing bindgen says anything about: it
    /// announces no item for an instantiation at all.
    template_member_functions: HashMap<QualifiedName, Vec<TemplateMemberFunction>>,
    /// The class template each concrete instantiation in these APIs
    /// instantiates, whose declarations are all bindgen reports of it.
    instantiated_templates: HashMap<QualifiedName, QualifiedName>,
    /// For each class these APIs give methods to, the member function templates
    /// bindgen reported for it. Keyed on the class which declares them, which
    /// for an instantiation is the class template: bindgen says nothing about
    /// an instantiation, so the template's declaration is all there is.
    member_function_templates: HashMap<QualifiedName, Vec<MemberFunctionTemplate>>,
    /// For each ordinary class in these APIs, the conversion operators, call
    /// operators and comparison operators bindgen reported for it. Not keyed
    /// for an instantiation, as the two maps above are: what a class
    /// template's conversion operator converts to is spelled from the
    /// template's own declaration, so `operator T` for an instantiation would
    /// name a type which does not exist.
    operators: HashMap<QualifiedName, ReportedOperators>,
    force_wrapper_generation: bool,
    /// See [`BuildFacts::msvc_target`].
    msvc_target: bool,
    parse_callback_results: &'a ParseCallbackResults,
    /// How many functions bindgen declared under each name, in each
    /// namespace and class.
    bindgen_declarations:
        std::collections::HashMap<(signature_check::DeclarationScope, String), usize>,
    /// The names in each namespace and class under which bindgen declared a
    /// `consteval` function, whatever spelled the keyword.
    consteval_declarations: std::collections::HashSet<(signature_check::DeclarationScope, String)>,
    /// The Rust name each conversion function and call operator bindgen
    /// generated asks for, by the function's API name: see
    /// [`Self::build_operator_rust_names`].
    operator_rust_names: HashMap<QualifiedName, String>,
    /// The comparison operators whose name a member the class declares
    /// under it already holds, by the function's API name: see
    /// [`Self::build_operator_rust_names`].
    withheld_operators: HashSet<QualifiedName>,
    /// Set while analysing a form leaving out default arguments which leaves
    /// out every parameter a `callback!` directive pairs, which the directive
    /// is not applied to.
    analysing_form_without_callback: bool,
    /// Set while the parameters of a function which is no move constructor
    /// are first analysed. A move constructor's source is analysed again
    /// later and given its own cast.
    refuses_volatile_object_rvalue: bool,
}

/// What one class's declaration says about where its members come from.
#[derive(Clone)]
struct Ancestry {
    /// Every base bindgen named, whatever the access. This is what C++ member
    /// name lookup walks: it finds a name first and applies access control to
    /// what it found afterwards, so a private base still hides and still makes
    /// a name ambiguous.
    bases: HashSet<QualifiedName>,
    /// The subset C++ inherits publicly, which is the only ancestry a member
    /// can actually be *called* through from outside the class.
    public_bases: HashSet<QualifiedName>,
    /// The subset C++ inherits virtually: one base subobject however many
    /// paths reach it.
    virtual_bases: HashSet<QualifiedName>,
    /// Whether bindgen reported a base it could not name - a template
    /// instantiation, which it announces through no callback. Such a base may
    /// declare anything and lead anywhere, so nothing here can be counted.
    has_unnamed_base: bool,
}

impl Ancestry {
    const fn bases(&self, inheritance: Inheritance) -> &HashSet<QualifiedName> {
        match inheritance {
            Inheritance::Any => &self.bases,
            Inheritance::Public => &self.public_bases,
        }
    }
}

/// How many base subobjects of one class another holds, from the bases each
/// class in the APIs declares.
pub struct Subobjects(HashMap<QualifiedName, Ancestry>);

impl Subobjects {
    #[must_use]
    pub fn of(apis: &ApiVec<PodPhase>) -> Self {
        Self(FnAnalyzer::build_ancestry(apis))
    }

    /// Whether `derived` holds exactly one `ancestor` subobject, through bases
    /// of any access: what naming a non-static member of `ancestor` on a
    /// `derived` object needs. `ancestor` itself is one.
    #[must_use]
    pub fn exactly_one(&self, derived: &QualifiedName, ancestor: &QualifiedName) -> bool {
        derived == ancestor || reached_exactly_once(&self.0, derived, ancestor, Inheritance::Any)
    }
}

/// Which bases a walk up an ancestry may pass through.
#[derive(Clone, Copy)]
enum Inheritance {
    /// Any base. A `using Base::foo;` may name a private one - re-exporting a
    /// private base's member is what the declaration is for.
    Any,
    /// Only bases C++ inherits publicly, which is what an outside caller can
    /// reach a member through without the class saying so.
    Public,
}

/// What a using-declaration brings in beside a member function of the same
/// name in the importer: an import, or a note where it cannot be bound.
#[derive(Default)]
struct BesideOwnMembers {
    imports: Vec<(ApiName, Box<FuncToConvert>)>,
    notes: Vec<MemberNote>,
}

/// What the analysis is told about the build rather than the headers.
pub struct BuildFacts {
    /// Whether every function is given a C++ wrapper, needed or not.
    pub(crate) force_wrapper_generation: bool,
    /// Whether the generated C++ is for an MSVC target. See
    /// [`crate::clang_target::generated_code_targets_msvc`].
    pub(crate) msvc_target: bool,
}

/// What the bindgen mod says of callbacks beyond the functions which take or
/// return them.
pub struct CallbackFacts {
    /// The function value types named by a `concrete!` directive or a typedef.
    pub(crate) named_function_types: Vec<(QualifiedName, FunctionSignature)>,
    /// Each function pointer field, by its class and name.
    pub(crate) pod_function_pointer_fields: Vec<(QualifiedName, String, FunctionSignature)>,
}

/// The members of one name a base declares several member functions of, as
/// far as importing them onto a deriving class goes.
#[derive(Default)]
struct OverloadFamily {
    /// The members imported, by their API names on the base.
    imported: HashSet<QualifiedName>,
    /// Each member left out, and why.
    left_out: Vec<String>,
    /// The bindgen identifier and C++ name of a member of the family, which
    /// the note for it is named from.
    note_name: Option<(String, CppOriginalName)>,
}

impl<'a> FnAnalyzer<'a> {
    pub(crate) fn analyze_functions(
        apis: ApiVec<PodPhase>,
        unsafe_policy: &'a UnsafePolicy,
        config: &'a IncludeCppConfig,
        parse_callback_results: &'a ParseCallbackResults,
        build: BuildFacts,
        callbacks: CallbackFacts,
        naming: Naming<'a>,
    ) -> ApiVec<FnPrePhase3> {
        let BuildFacts {
            force_wrapper_generation,
            msvc_target,
        } = build;
        let Naming {
            concrete: concrete_names,
            index: names,
        } = naming;
        let CallbackFacts {
            named_function_types: function_type_directives,
            pod_function_pointer_fields,
        } = callbacks;
        let apis = comparison_operators::attach_non_member_comparison_operators(
            apis,
            parse_callback_results,
            names,
        );
        let ancestry = Self::build_ancestry(&apis);
        let scoped_enums = apis
            .iter()
            .filter_map(|api| match api {
                Api::Enum { name, .. } if parse_callback_results.is_scoped_enum(&name.name) => {
                    Some(name.name.clone())
                }
                _ => None,
            })
            .collect();
        let mut me = Self {
            unsafe_policy,
            extra_apis: ApiVec::new(),
            type_converter: TypeConverter::new(
                config,
                &apis,
                parse_callback_results,
                concrete_names,
                names,
            ),
            bridge_name_tracker: BridgeNameTracker::new(),
            config,
            names,
            overloads: OverloadTracker::default(),
            pod_safe_types: pod_safe_types(&apis),
            moveit_safe_types: Self::build_correctly_sized_type_set(&apis),
            imported_instantiations: apis
                .iter()
                .filter(|api| {
                    matches!(
                        api,
                        Api::ExternCppType {
                            definition: ImportedDefinition::Instantiation,
                            ..
                        }
                    )
                })
                .map(|api| api.name().clone())
                .collect(),
            subclasses_by_superclass: subclass::subclasses_by_superclass(&apis),
            nested_type_name_map: Self::build_nested_type_map(&apis),
            nested_cpp_names: NestedCppNames::new(config, apis.iter().map(Api::name_info)),
            generic_types: Self::build_generic_type_set(&apis),
            instantiable_concrete_types: instantiable_concrete_types(&apis, config),
            concrete_type_aliases: concrete_type_aliases(&apis),
            existing_superclass_trait_api_names: HashSet::new(),
            superclass_trait_item_keys: HashMap::new(),
            instantiation_member_idents: HashMap::new(),
            unoverridable_pure_virtuals: HashMap::new(),
            all_unoverridable_pure_virtuals: Vec::new(),
            ambiguous_super_calls: HashMap::new(),
            specialization_by_value: None,
            specialization_by_rvalue_reference: None,
            accessed_variable: None,
            super_helpers: HashMap::new(),
            inherited_override_refusals: HashMap::new(),
            inherited_virtual_overrides: HashMap::new(),
            override_inherited_refusals: HashMap::new(),
            virtuals_not_overridable: HashMap::new(),
            override_inherited_grants: HashMap::new(),
            inherited_virtuals_left_out: HashMap::new(),
            closure_holders: HashMap::new(),
            function_value_types: HashMap::new(),
            function_pointer_adapters: HashMap::new(),
            function_types_by_identity: HashMap::new(),
            function_type_directives: HashMap::new(),
            pure_virtual_overrides: HashMap::new(),
            using_declarations_by_base: parse_callback_results.usings().member_imports(
                apis.iter().filter_map(|api| match api {
                    Api::Struct { name, .. } => Some(&name.name),
                    _ => None,
                }),
                |derived, base| reached_exactly_once(&ancestry, derived, base, Inheritance::Any),
            ),
            using_declared_bases: HashMap::new(),
            using_declared_overloads: HashMap::new(),
            using_declared_statics: HashMap::new(),
            ancestry,
            scoped_enums,
            closure_referent_classes: apis
                .iter()
                .filter_map(|api| match api {
                    Api::Struct { name, .. } => Some(name.name.clone()),
                    _ => None,
                })
                .collect(),
            enums: apis
                .iter()
                .filter_map(|api| match api {
                    Api::Enum { name, .. } => Some(name.name.clone()),
                    _ => None,
                })
                .collect(),
            enums_holding_every_value: apis
                .iter()
                .filter_map(|api| match api {
                    Api::Enum { name, item } if item.holds_every_value() => Some(name.name.clone()),
                    _ => None,
                })
                .collect(),
            template_member_functions: Self::build_template_member_functions(
                &apis,
                parse_callback_results,
            ),
            instantiated_templates: apis
                .iter()
                .filter_map(|api| match api {
                    Api::ConcreteType {
                        name,
                        rs_definition,
                        cpp_definition,
                        holder_surface: None,
                        ..
                    } => instantiated_template(rs_definition.as_deref(), cpp_definition)
                        .map(|template| (name.name.clone(), template)),
                    _ => None,
                })
                .collect(),
            member_function_templates: Self::build_member_function_templates(
                &apis,
                parse_callback_results,
            ),
            operators: Self::build_operators(&apis, parse_callback_results),
            force_wrapper_generation,
            msvc_target,
            parse_callback_results,
            operator_rust_names: HashMap::new(),
            withheld_operators: HashSet::new(),
            analysing_form_without_callback: false,
            refuses_volatile_object_rvalue: false,
            bindgen_declarations: signature_check::bindgen_declaration_counts(
                apis.iter().filter_map(|api| match api {
                    Api::Function { name, fun, .. } => Some((name, fun.as_ref())),
                    _ => None,
                }),
            ),
            consteval_declarations: signature_check::bindgen_consteval_declarations(
                apis.iter().filter_map(|api| match api {
                    Api::Function { name, fun, .. } => Some((name, fun.as_ref())),
                    _ => None,
                }),
            ),
        };
        me.note_virtual_method_cpp_names(&apis);
        me.reserve_ideal_names(&apis);
        me.read_named_function_types(function_type_directives);
        let apis = me.check_pod_function_pointer_fields(apis, pod_function_pointer_fields);
        let mut results = ApiVec::new();
        convert_apis(
            apis,
            &mut results,
            |name, fun, ()| Ok(me.analyze_foreign_fn_and_subclasses(&name, fun)),
            Api::struct_unchanged,
            Api::enum_unchanged,
            Api::typedef_unchanged,
            Api::subclass_unchanged,
        );
        // Before the passes below, which decide what else to put on a concrete
        // type by asking whether it has a surface: one worked out for a type
        // which already existed is not on it yet, and a holder which acquired
        // its `get` afterwards would have been given the template's own `get`
        // as well - two methods of one name, in generated Rust which does not
        // compile.
        let results = me.add_inherited_virtual_overrides(results);
        let results = attach_deferred_holder_surfaces(&mut me.type_converter, results);
        let (results, beside_own_members) = me.add_using_declaration_imports(results);
        let results = me.add_inherited_member_imports(results);
        let results = me.add_template_instantiation_members(results);
        let results = me.add_member_function_template_notes(results);
        let results = me.add_operator_notes(results);
        // Last of the methods, so that every name the importer had before is
        // taken before these are numbered.
        let results = me.add_imports_beside_own_members(results, beside_own_members);
        let (results, answered) = me.add_instantiation_base_members(results);
        let results = me.add_instantiation_using_notes(results, &answered);
        let results = me.add_function_value_entry_points(results);
        let results = me.add_function_value_members(results);
        let results = me.add_constructors_present(results);
        let results = me.add_subclass_constructors(results);
        let mut results = me.add_omitted_argument_forms(results);
        results.extend(
            std::mem::take(&mut me.extra_apis)
                .into_iter()
                .map(add_analysis),
        );
        let results = me.settle_std_container_elements(results);
        // Again, because the passes above convert types of their own and may
        // have worked out a surface for a holder since.
        attach_deferred_holder_surfaces(&mut me.type_converter, results)
    }

    /// Checks each function pointer field of a POD class for a signature
    /// Rust would call wrongly at the ABI: a class not known to be plain
    /// data by value, a pointer to member function, or a function type
    /// bindgen misread. One is recorded on the class, which keeps the field as
    /// an opaque value of the same size rather than as a function Rust could
    /// call with the wrong types; every other field keeps the type bindgen
    /// gave it.
    fn check_pod_function_pointer_fields(
        &self,
        apis: ApiVec<PodPhase>,
        fields: Vec<(QualifiedName, String, FunctionSignature)>,
    ) -> ApiVec<PodPhase> {
        let mut unbound: HashMap<QualifiedName, Vec<(String, String)>> = HashMap::new();
        for (class, field, signature) in fields {
            let pointer = signature
                .pointer
                .as_ref()
                .expect("a function pointer field has the pointer marker's facts");
            // Only where Rust calling through the field would be wrong at
            // the ABI: anything else keeps the type it always had.
            let refusal = match pointer.kind {
                FunctionPointerKind::MemberPointer => {
                    Some("it is a pointer to member function".to_string())
                }
                _ if matches!(
                    signature.shape,
                    SignatureShape::Unsupported(UnsupportedSignature::MisreadParameters)
                ) =>
                {
                    Some(UnsupportedSignature::MisreadParameters.to_string())
                }
                _ => self.class_by_value_in(&pointer.function),
            };
            if let Some(refusal) = refusal {
                unbound.entry(class).or_default().push((field, refusal));
            }
        }
        if unbound.is_empty() {
            return apis;
        }
        apis.into_iter()
            .map(|api| match api {
                Api::Struct {
                    name,
                    details,
                    mut analysis,
                } if matches!(analysis.kind, TypeKind::Pod) => {
                    if let Some(fields) = unbound.swap_remove(&name.name) {
                        analysis.unbound_function_pointer_fields = fields;
                    }
                    Api::Struct {
                        name,
                        details,
                        analysis,
                    }
                }
                other => other,
            })
            .collect()
    }

    /// Which part of the function type `function` is a class passed by
    /// value which these bindings do not know to be plain data, and so may
    /// be passed by invisible reference, as `std::string` is.
    fn class_by_value_in(&self, function: &Type) -> Option<String> {
        let Type::FnPtr(function) = function else {
            return None;
        };
        let not_plain = |ty: &Type| match ty {
            Type::Path(path) if path.qself.is_none() && !is_signature_scalar(ty) => {
                let first = path.path.segments.first().map(|s| s.ident.to_string());
                let last = path.path.segments.last().map(|s| s.ident.to_string());
                match (first.as_deref(), last.as_deref()) {
                    (_, Some("__bindgen_marker_Opaque")) => true,
                    (Some("root"), _) => !self
                        .pod_safe_types
                        .contains(&QualifiedName::from_type_path(path)),
                    _ => false,
                }
            }
            _ => false,
        };
        if let Some(index) = function
            .inputs
            .iter()
            .position(|input| not_plain(&input.ty))
        {
            return Some(format!(
                "parameter {} takes a class by value which is not known to be plain data, \
                 which C++ may pass by invisible reference",
                index + 1
            ));
        }
        match &function.output {
            ReturnType::Type(_, ty) if not_plain(ty) => Some(
                "it returns a class by value which is not known to be plain data, which C++ \
                 may return through a hidden pointer"
                    .to_string(),
            ),
            _ => None,
        }
    }

    /// Files each named function value type, from a `concrete!` directive or
    /// an adopted typedef, by its signature for [`Self::function_value_type`]
    /// and for [`Self::add_function_value_members`]. The first name of a
    /// signature wins. A name for a signature beyond a function value leaves
    /// an opaque type without members.
    fn read_named_function_types(&mut self, named: Vec<(QualifiedName, FunctionSignature)>) {
        for (name, signature) in named {
            if !signature.is_closure_target() {
                continue;
            }
            let SignatureShape::Supported { params, ret } = &signature.shape else {
                continue;
            };
            let Ok(converted) = self.convert_signature(
                &signature,
                &Namespace::new(),
                ConvertErrorFromCpp::UnsupportedFunctionValueSignature,
            ) else {
                continue;
            };
            if self
                .function_type_directives
                .contains_key(&converted.identity)
            {
                continue;
            }
            self.function_type_directives
                .insert(converted.identity, name.clone());
            // Members whether or not anything else names the type.
            self.function_value_types
                .entry(name)
                .or_insert_with(|| FunctionValueSignature {
                    params: params.iter().map(|p| p.ty.clone().into()).collect(),
                    ret: ret.as_ref().map(|r| r.ty.clone().into()),
                });
        }
    }

    /// A second entry point for each function and method a closure is passed
    /// to, taking a function value C++ made in place of each closure: see
    /// [`Self::convert_function_value_arg`]. It is called `<name>_fn`, or
    /// numbered by the overload tracker where that is taken. Every name C++
    /// declares is numbered before this runs, so none of them moves.
    ///
    /// A constructor gets none: its name is `new` and its overloads are
    /// told apart by number, which a second entry point would join.
    fn add_function_value_entry_points(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> ApiVec<FnPrePhase1> {
        let mut entry_points = Vec::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis,
            } = api
            else {
                continue;
            };
            // A function pointer whose signature only the raw form carries
            // leaves the first entry point refused, saying so, and the second
            // made all the same.
            let raw_only = matches!(
                &analysis.ignore_reason,
                Err(ConvertErrorWithContext(ConvertErrorFromCpp::Argument { err, .. }, _))
                    if matches!(**err, ConvertErrorFromCpp::FunctionPointerRawOnly(_))
            );
            if (analysis.ignore_reason.is_err() && !raw_only)
                || !matches!(
                    analysis.kind,
                    FnKind::Function
                        | FnKind::Method {
                            method_kind: MethodKind::Normal
                                | MethodKind::Static
                                | MethodKind::Virtual(_)
                                | MethodKind::PureVirtual(_),
                            ..
                        }
                )
            {
                continue;
            }
            let closures: Vec<bool> = if raw_only {
                fun.function_type_params
                    .iter()
                    .map(|param| {
                        param.as_ref().is_some_and(|param| {
                            (param.signature.pointer.is_some() && param.passing == Passing::Value)
                                || (param.signature.is_closure_target()
                                    && matches!(
                                        param.passing,
                                        Passing::Value | Passing::ConstReference
                                    ))
                        })
                    })
                    .collect()
            } else {
                // A function pointer by what C++ declared, not by how this
                // entry point passes it: a `callback!` directive adapts a
                // destroy function into no closure, and the second entry point
                // takes it raw all the same.
                analysis
                    .param_details
                    .iter()
                    .enumerate()
                    .map(|(index, param)| {
                        param.conversion.closure_glue().is_some()
                            || fun
                                .function_type_params
                                .get(index)
                                .and_then(Option::as_ref)
                                .is_some_and(|param| {
                                    param.passing == Passing::Value
                                        && param.signature.pointer.as_ref().is_some_and(|pointer| {
                                            pointer.kind == FunctionPointerKind::Pointer
                                        })
                                })
                    })
                    .collect()
            };
            if !closures.contains(&true) || closures.len() != fun.inputs.len() {
                continue;
            }
            let mut entry_point = fun.clone();
            entry_point.provenance = Provenance::SynthesizedOther;
            for (param, closure) in entry_point.function_type_params.iter_mut().zip(&closures) {
                if let (Some(param), true) = (param, closure) {
                    param.function_value = true;
                }
            }
            let ns = name.name.get_namespace();
            let api_name = ApiName::new_with_cpp_name(
                ns,
                make_ident(generated_names::companion(
                    name.name.get_final_item(),
                    "function_value",
                )),
                name.cpp_name_if_present().cloned(),
            );
            let candidate = format!("{}_fn", analysis.rust_name);
            let impl_for = match &analysis.kind {
                FnKind::Method { impl_for, .. } => Some(impl_for.clone()),
                _ => None,
            };
            entry_points.push((api_name, entry_point, impl_for, candidate));
        }
        let mut results = apis;
        for (api_name, entry_point, impl_for, candidate) in entry_points {
            let ns = api_name.name.get_namespace().clone();
            let rust_name = match &impl_for {
                Some(impl_for) => {
                    self.get_overload_name(&ns, impl_for.get_final_item(), candidate, None)
                        .0
                }
                None => self.get_function_overload_name(&ns, candidate, None).0,
            };
            let (analysis, api_name) = self.analyze_foreign_fn(
                &api_name,
                &entry_point,
                TypeConversionSophistication::Regular,
                Some(rust_name),
            );
            // Nothing to say about one which cannot be made: the function
            // it stands beside is bound.
            if analysis.ignore_reason.is_ok() {
                results.push(Api::Function {
                    name: api_name,
                    fun: entry_point,
                    analysis,
                });
            }
        }
        results
    }

    /// `call`, `is_empty` and `copy` for each function value type made: see
    /// [`Self::function_value_type`].
    fn add_function_value_members(&mut self, apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase1> {
        let types: Vec<(QualifiedName, FunctionValueSignature)> = self
            .function_value_types
            .iter()
            .map(|(name, signature)| (name.clone(), signature.clone()))
            .collect();
        let mut results = apis;
        for (ty, signature) in types {
            for member in FunctionValueMember::ALL {
                let ident = make_ident(generated_names::member_item(
                    ty.get_final_item(),
                    member.name(),
                ));
                let cpp_name = CppOriginalName::from_function_value_member(member.name());
                let api_name = ApiName::new_with_cpp_name(
                    ty.get_namespace(),
                    ident.clone(),
                    Some(cpp_name.clone()),
                );
                let (rust_name, _) = self.get_overload_name(
                    ty.get_namespace(),
                    ty.get_final_item(),
                    member.name().to_string(),
                    None,
                );
                let fun = function_value_member(&ty, &signature, member, ident, cpp_name);
                self.analyze_and_add(
                    &api_name,
                    fun,
                    &mut results,
                    TypeConversionSophistication::Regular,
                    Some(rust_name),
                );
            }
            if let Some(pointer) = self.function_pointer_adapters.get(&ty).cloned() {
                let name = "from_function_pointer";
                let ident = make_ident(generated_names::member_item(ty.get_final_item(), name));
                let cpp_name = CppOriginalName::from_function_value_member(name);
                let api_name = ApiName::new_with_cpp_name(
                    ty.get_namespace(),
                    ident.clone(),
                    Some(cpp_name.clone()),
                );
                let (rust_name, _) = self.get_overload_name(
                    ty.get_namespace(),
                    ty.get_final_item(),
                    name.to_string(),
                    None,
                );
                // The potentially throwing type, whichever pointer of this
                // signature was met first: a `noexcept` one converts to it,
                // and a throwing one cast to a `noexcept` type is called as
                // one which cannot throw.
                let mut pointer = pointer;
                if let Some(facts) = pointer.pointer.as_mut() {
                    facts.make_potentially_throwing();
                }
                let fun = function_value_from_pointer(&ty, pointer, ident, cpp_name);
                self.analyze_and_add(
                    &api_name,
                    fun,
                    &mut results,
                    TypeConversionSophistication::Regular,
                    Some(rust_name),
                );
            }
        }
        results
    }

    /// The C++ names of every virtual method we've been given.
    ///
    /// A Rust subclass's peer class declares an override for each of its
    /// superclass's virtual methods, under that method's own C++ name, so
    /// these are the names its `_super` helpers must steer clear of.
    ///
    /// Gathered across every class rather than per superclass, because which
    /// receiver a method belongs to isn't settled until its parameters have
    /// been converted, and that happens long after this. Erring wide only ever
    /// costs an unrelated helper an extra `autocxx` in a name nobody was going
    /// to collide with; erring narrow would let a real collision through.
    /// The key of the trait item standing for `superclass`'s method
    /// `rust_name`: `<superclass>_<method>_trait_item`, or its first numbered
    /// form no other item holds. One per method, whichever subclass asks.
    fn superclass_trait_item_key(
        &mut self,
        superclass: &QualifiedName,
        rust_name: &str,
    ) -> QualifiedName {
        let stem = SubclassName::get_trait_api_name(superclass, rust_name);
        if let Some(key) = self.superclass_trait_item_keys.get(&stem) {
            return key.clone();
        }
        let key = self.names.allocate_item(
            stem.get_namespace(),
            stem.get_final_item(),
            Entry::generated(Kind::Item, Phase::Functions),
        );
        self.superclass_trait_item_keys.insert(stem, key.clone());
        key
    }

    /// The names of a peer's upcasts to `superclass`: see [`PeerUpcasts`].
    /// Not recorded: peers are separate classes, so one peer's upcast cannot
    /// meet another's.
    fn peer_upcasts(&self, superclass: &QualifiedName) -> PeerUpcasts {
        let free = |stem: String| {
            name_index::first_free(&stem, 0, |candidate| {
                self.names.is_given(&Scope::PeerMembers, candidate)
            })
            .0
        };
        let super_name = superclass.get_final_item();
        PeerUpcasts {
            as_ref: free(generated_names::subclass_as(super_name, "")),
            as_mut: free(generated_names::subclass_as(super_name, "_mut")),
        }
    }

    /// Note the C++ name of every virtual method, which a peer class
    /// declares to override it.
    fn note_virtual_method_cpp_names(&mut self, apis: &ApiVec<PodPhase>) {
        for api in apis.iter() {
            let Api::Function { name, fun, .. } = api else {
                continue;
            };
            if fun.facts.virtualness.is_none() {
                continue;
            }
            let cpp_name = name.cpp_name().to_string_for_cpp_generation().to_string();
            let entry = Entry::from_cpp(Kind::Method, Phase::Functions, &cpp_name, Some(&cpp_name));
            self.names.give(&Scope::PeerMembers, &cpp_name, entry);
        }
    }

    /// Return the set of 'moveit safe' types. That must include only types where
    /// the size is known to be correct.
    ///
    /// Read for return values only. A constructor asks
    /// `find_types_with_no_rust_storage` instead, and
    /// `generate_constructor_impl` hands back a `UniquePtr` rather than a
    /// `New` for anything in it.
    ///
    /// A struct stays in here even if `mark_types_abstract` later makes it a
    /// `TypeKind::Abstract`, whose Rust side *is* cxx's zero-sized opaque
    /// type - this set is built before abstractness is worked out. A function
    /// returning such a type by value therefore gets an `impl New` over a
    /// zero-sized Rust type, and the only bar to that is the C++ compiler:
    /// the shim autocxx generates *calls* that function, which C++ refuses for
    /// a genuinely abstract class (the declaration alone is accepted by both
    /// gcc and clang, whatever [class.abstract]/3 says; the diagnosis comes at
    /// the call). Constructors, `CopyNew` and `MoveNew` are removed for such a
    /// type, so the by-value return is the only way in at all.
    ///
    /// What that leaves is a class autocxx calls abstract while C++ does not,
    /// where the shim would compile. Two attempts to build one failed - a
    /// private override and a typedef'd parameter type, both of which
    /// `mark_types_abstract` sees through - but "no counterexample found" is
    /// not the same as "cannot happen", and that analysis reconstructs
    /// inheritance and compares converted `syn::Type` signatures rather than
    /// asking C++. The fix if one is ever found is to decide the return shape
    /// from the final Rust representation rather than from a set built four
    /// phases earlier.
    fn build_correctly_sized_type_set(apis: &ApiVec<PodPhase>) -> HashSet<QualifiedName> {
        apis.iter()
            .filter(|api| {
                matches!(
                    api,
                    Api::Struct { .. }
                        | Api::Enum { .. }
                        | Api::ExternCppType {
                            details: ExternCppType { opaque: false, .. },
                            ..
                        }
                )
            })
            .map(|api| api.name().clone())
            .chain(known_types().get_moveit_safe_types())
            .collect()
    }

    fn build_generic_type_set(apis: &ApiVec<PodPhase>) -> HashSet<QualifiedName> {
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct {
                    analysis: PodAnalysis { num_generics, .. },
                    ..
                } if *num_generics > 0 => Some(api.name().clone()),
                _ => None,
            })
            .collect()
    }

    /// The member functions bindgen reported for each class template which
    /// some concrete instantiation here instantiates.
    ///
    /// Collected from the instantiations rather than from the class templates,
    /// because an instantiation is the only thing which is going to ask: a
    /// class template's own members are never bound - see
    /// `ConvertErrorFromCpp::MethodOfGenericType`.
    fn build_template_member_functions(
        apis: &ApiVec<PodPhase>,
        parse_callback_results: &ParseCallbackResults,
    ) -> HashMap<QualifiedName, Vec<TemplateMemberFunction>> {
        apis.iter()
            .filter_map(|api| match api {
                Api::ConcreteType {
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } => instantiated_template(rs_definition.as_deref(), cpp_definition),
                _ => None,
            })
            .filter_map(|template| {
                let members = parse_callback_results.template_member_functions(&template);
                (!members.is_empty()).then(|| (template, members.to_vec()))
            })
            .collect()
    }

    /// The member function templates bindgen reported for each class which is
    /// going to have an `impl` block to put a note in.
    ///
    /// Two kinds of class ask: an ordinary one, which declares its own, and a
    /// concrete instantiation, whose members are the class template's - keyed
    /// on the template for the same reason
    /// [`Self::build_template_member_functions`] is.
    fn build_member_function_templates(
        apis: &ApiVec<PodPhase>,
        parse_callback_results: &ParseCallbackResults,
    ) -> HashMap<QualifiedName, Vec<MemberFunctionTemplate>> {
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } => Some(name.name.clone()),
                Api::ConcreteType {
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } => instantiated_template(rs_definition.as_deref(), cpp_definition),
                _ => None,
            })
            .filter_map(|owner| {
                let members = parse_callback_results.member_function_templates(&owner);
                (!members.is_empty()).then(|| (owner, members.to_vec()))
            })
            .collect()
    }

    /// The conversion operators, call operators and comparison operators
    /// bindgen reported for each ordinary class, and the operator templates
    /// it reported for each class or enumeration one takes.
    ///
    /// Only a class which declares them itself, unlike the two maps above: a
    /// conversion operator is reported with the target type the *declaration*
    /// spells, so a class template's `operator T` would have an instantiation
    /// tell the reader about a type called `T`.
    fn build_operators(
        apis: &ApiVec<PodPhase>,
        parse_callback_results: &ParseCallbackResults,
    ) -> HashMap<QualifiedName, ReportedOperators> {
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } | Api::Enum { name, .. } => Some(name.name.clone()),
                _ => None,
            })
            .filter_map(|owner| {
                let conversions = parse_callback_results.conversion_functions(&owner);
                let calls = parse_callback_results.call_operators(&owner);
                let comparisons = parse_callback_results.ungenerated_comparison_operators(&owner);
                let overloaded = parse_callback_results.ungenerated_overloaded_operators(&owner);
                (!conversions.is_empty()
                    || !calls.is_empty()
                    || !comparisons.is_empty()
                    || !overloaded.is_empty())
                .then(|| {
                    (
                        owner,
                        ReportedOperators {
                            conversions: conversions.to_vec(),
                            calls: calls.to_vec(),
                            ungenerated_comparisons: comparisons.to_vec(),
                            ungenerated_overloaded: overloaded.to_vec(),
                        },
                    )
                })
            })
            .collect()
    }

    /// Every class's bases, as the two import passes need them.
    fn build_ancestry(apis: &ApiVec<PodPhase>) -> HashMap<QualifiedName, Ancestry> {
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct {
                    name,
                    analysis:
                        PodAnalysis {
                            bases,
                            public_bases,
                            virtual_bases,
                            has_unnamed_base,
                            ..
                        },
                    ..
                } => Some((
                    name.name.clone(),
                    Ancestry {
                        bases: bases.clone(),
                        public_bases: public_bases.clone(),
                        virtual_bases: virtual_bases.clone(),
                        has_unnamed_base: *has_unnamed_base,
                    },
                )),
                _ => None,
            })
            .collect()
    }

    /// Builds a mapping from a qualified type name to the last 'nest'
    /// of its name, if it has multiple elements.
    fn build_nested_type_map(apis: &ApiVec<PodPhase>) -> HashMap<QualifiedName, String> {
        apis.iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } | Api::Enum { name, .. } => name
                    .cpp_name()
                    .final_segment_if_any()
                    .map(|suffix| (name.name.clone(), suffix.to_string())),
                _ => None,
            })
            .collect()
    }

    fn convert_boxed_type(
        &mut self,
        ty: Box<Type>,
        ns: &Namespace,
    ) -> Result<Annotated<Box<Type>>, ConvertErrorFromCpp> {
        let ctx = TypeConversionContext::OuterType {};
        let mut annotated = self.type_converter.convert_boxed_type(ty, ns, &ctx)?;
        // Converted all the same, so that the function's parameters are
        // complete for telling its overloads apart, and refused as a
        // parameter: see `analyze_foreign_fn`. A return is bound as a
        // `UniquePtr`: see `convert_return_type`.
        if let Some(container) = self.type_converter.specialization_by_value(&annotated) {
            self.specialization_by_value.get_or_insert(container);
        }
        if let Some(container) = self
            .type_converter
            .specialization_by_rvalue_reference(&annotated)
        {
            self.specialization_by_rvalue_reference
                .get_or_insert(container);
        }
        self.extra_apis.append(&mut annotated.extra_apis);
        Ok(annotated)
    }

    fn get_cxx_bridge_name(
        &mut self,
        type_name: Option<&str>,
        found_name: &str,
        ns: &Namespace,
    ) -> String {
        self.bridge_name_tracker
            .get_unique_cxx_bridge_name(self.names, type_name, found_name, ns)
    }

    fn is_on_allowlist(&self, type_name: &QualifiedName) -> bool {
        self.nested_cpp_names.is_on_allowlist(type_name)
    }

    fn is_generic_type(&self, type_name: &QualifiedName) -> bool {
        self.generic_types.contains(type_name)
    }

    /// Whether a `block_functions!` directive names this function.
    ///
    /// A method is named with its class, a free function without one. So a
    /// free function is asked about at its one name, namespaces in front, and
    /// a method only under each spelling of the class which declares it - a
    /// nested class answers both to the `Outer::Inner` C++ uses and to the
    /// `Outer_Inner` bindgen flattened it into, and a directive may leave the
    /// namespaces off either way because the blocklist matches any tail of
    /// the name asked about. What a method is never asked about is its
    /// class-less diagnostic name: that keeps the namespaces while dropping
    /// the class, so asking would let `block_functions!("ns::f")` claim the
    /// method `ns::C::f` - and count itself matched - with no free function
    /// `ns::f` in sight.
    ///
    /// Every spelling of the class is asked about and no `||` short-circuits
    /// past one, because the config records a request as matched where it
    /// answers the question, so stopping at the first spelling to answer
    /// would leave a second request naming this same function by the other
    /// spelling looking unmatched.
    ///
    /// Only an ordinary function or method is asked about. A constructor or
    /// destructor is `block_constructors!`'s territory, and even that
    /// directive only stops the synthesis of the special members C++ declares
    /// implicitly; one declared explicitly is bound as usual.
    fn is_blocked_by_directive(
        &self,
        kind: &FnKind,
        diagnostic_name: &QualifiedName,
        members: &[String],
    ) -> bool {
        let impl_for = match kind {
            FnKind::Function => None,
            FnKind::Method {
                impl_for,
                method_kind:
                    MethodKind::Normal
                    | MethodKind::Static
                    | MethodKind::Virtual(_)
                    | MethodKind::PureVirtual(_),
            } => Some(impl_for),
            FnKind::Method { .. } | FnKind::TraitMethod { .. } => return false,
        };
        let Some(impl_for) = impl_for else {
            return self
                .config
                .is_on_function_blocklist(&diagnostic_name.to_cpp_name());
        };
        let mut blocked = false;
        for spelling in self.nested_cpp_names.spellings(impl_for) {
            for member in members {
                if self
                    .config
                    .is_on_function_blocklist(&NestedCppNames::member_spelling(&spelling, member))
                {
                    blocked = true;
                }
            }
        }
        blocked
    }

    /// What a `returns_borrow_from!` directive promises about the reference
    /// this function returns.
    ///
    /// Named exactly as `block_functions!` names a function, and asked the
    /// same way, for the reasons [`Self::is_blocked_by_directive`] sets out: a
    /// method only under each spelling of the class which declares it, a free
    /// function under its own name, and never a method under a class-less
    /// spelling.
    ///
    /// Two spellings of the same class reach the same directives, so they can
    /// only disagree where two directives do - which is the conflict the
    /// config reports and this passes on.
    ///
    /// `unsafe_references_wrapped` is left exactly as it was, and a directive
    /// written in such a block does nothing. That mode hands back an
    /// `autocxx::CppLtRef<'a, T>` while its reference *parameters* are the
    /// lifetime-free `CppRef<T>`, so there is no parameter lifetime for a
    /// promise to name, and admitting the functions it declines today would
    /// only put more of them behind an `'a` which no parameter constrains. The
    /// directives are still asked, so that one written there counts as having
    /// named the function rather than being reported as naming nothing.
    fn borrow_source_by_directive(
        &self,
        kind: &FnKind,
        diagnostic_name: &QualifiedName,
        members: &[String],
        declaring_base: Option<&QualifiedName>,
    ) -> BorrowSourceMatch {
        let found = self.borrow_source_named(kind, diagnostic_name, members, declaring_base);
        if self.config.unsafe_policy.requires_cpprefs() {
            return BorrowSourceMatch::None;
        }
        found
    }

    /// The directives which name this function, whatever is then done with
    /// them. See [`Self::borrow_source_by_directive`]. A member imported from
    /// `declaring_base` is named under the base's spellings too, which are the
    /// ones its C++ author wrote.
    fn borrow_source_named(
        &self,
        kind: &FnKind,
        diagnostic_name: &QualifiedName,
        members: &[String],
        declaring_base: Option<&QualifiedName>,
    ) -> BorrowSourceMatch {
        let impl_for = match kind {
            FnKind::Function => None,
            FnKind::Method {
                impl_for,
                method_kind:
                    MethodKind::Normal
                    | MethodKind::Static
                    | MethodKind::Virtual(_)
                    | MethodKind::PureVirtual(_),
            } => Some(impl_for),
            FnKind::Method { .. } | FnKind::TraitMethod { .. } => return BorrowSourceMatch::None,
        };
        let Some(impl_for) = impl_for else {
            return self.config.borrow_source(&diagnostic_name.to_cpp_name());
        };
        let mut found = BorrowSourceMatch::None;
        let base_names = declaring_base.into_iter().flat_map(|base| {
            std::iter::once(base).chain(self.concrete_type_aliases.get(base).into_iter().flatten())
        });
        let spellings = std::iter::once(impl_for)
            .chain(base_names)
            .flat_map(|class| self.nested_cpp_names.spellings(class))
            .flat_map(|spelling| {
                members
                    .iter()
                    .map(move |member| NestedCppNames::member_spelling(&spelling, member))
            });
        for spelling in spellings {
            let answer = self.config.borrow_source(&spelling);
            found = match (found, answer) {
                (BorrowSourceMatch::Conflict(first, second), _) => {
                    BorrowSourceMatch::Conflict(first, second)
                }
                (_, BorrowSourceMatch::Conflict(first, second)) => {
                    BorrowSourceMatch::Conflict(first, second)
                }
                (BorrowSourceMatch::None, answer) => answer,
                (BorrowSourceMatch::One(first), BorrowSourceMatch::One(second))
                    if first != second =>
                {
                    BorrowSourceMatch::Conflict(first, second)
                }
                (found, _) => found,
            };
        }
        found
    }

    /// The base class a member imported from a base was declared in, and its
    /// C++ name there, where `fun` is such a member.
    fn declaring_base(
        &self,
        name: &ApiName,
        fun: &FuncToConvert,
    ) -> Option<(QualifiedName, CppEffectiveName)> {
        match &fun.synthetic_cpp {
            Some((
                CppFunctionBody::BaseClassMethodCall { base, method, .. }
                | CppFunctionBody::InheritedOverloadCall { base, method, .. },
                _,
            )) => Some((base.clone(), method.clone())),
            // A static member a class inherits from an instantiation, which is
            // called there, as are the forms leaving out its default arguments.
            Some((CppFunctionBody::InstantiationMemberCall { class, method, .. }, _))
                if fun.self_ty.as_ref() != Some(class) =>
            {
                Some((class.clone(), method.clone()))
            }
            Some((CppFunctionBody::StaticMethodCall(ns, class, method), _)) => {
                let class = QualifiedName::new(ns, class.clone());
                (fun.self_ty.as_ref() != Some(&class)).then(|| (class, method.clone()))
            }
            // A `using Base::foo;` import whose shim calls the member on the
            // receiver and so does not name the base.
            Some((CppFunctionBody::FunctionCall(_, method), CppFunctionKind::Method)) => self
                .using_declared_bases
                .get(&name.name)
                .map(|base| (base.clone(), method.clone())),
            // A static member such an import calls on the importer.
            None => self
                .using_declared_statics
                .get(&name.name)
                .map(|import| (import.base.clone(), name.cpp_name())),
            _ => None,
        }
    }

    /// Why a `returns_borrow_from!` directive which resolves on this function
    /// is refused all the same: it is a virtual method of a class some
    /// `subclass!` directive names.
    ///
    /// Such a method is written out three more times - as the method of the
    /// `_methods` trait a Rust subclass implements, as the trampoline C++
    /// calls to reach that implementation, and as the `_super` helper - and
    /// none of those is built from the parameters the promise was marked on,
    /// so each would leave the returned reference's lifetime to elision: the
    /// receiver's in the trait, whatever the directive said, and no lifetime
    /// at all in the trampoline. Binding the method for callers while its
    /// override said something else about the same reference would be two
    /// answers to one question, so the method is refused whole and
    /// [`Self::analyze_foreign_fn_and_subclasses`] makes none of those items
    /// for it.
    ///
    /// A virtual method of a class nobody subclasses from Rust has no such
    /// items and binds as any other method does.
    fn borrow_source_on_subclassed_virtual(
        &self,
        kind: &FnKind,
        function: &str,
    ) -> Option<ConvertErrorFromCpp> {
        let FnKind::Method {
            impl_for,
            method_kind,
            ..
        } = kind
        else {
            return None;
        };
        let is_pure = match method_kind {
            MethodKind::Virtual(_) => false,
            MethodKind::PureVirtual(_) => true,
            _ => return None,
        };
        self.subclasses_by_superclass(impl_for).next()?;
        let function = function.to_string();
        let class = impl_for.to_cpp_name();
        Some(if is_pure {
            ConvertErrorFromCpp::BorrowSourceOnSubclassPureVirtual { function, class }
        } else {
            ConvertErrorFromCpp::BorrowSourceOnSubclassVirtual { function, class }
        })
    }

    /// Why no Rust subclass may override a virtual method of this shape, if
    /// none may. See [`Self::analyze_foreign_fn_and_subclasses`].
    /// [`Self::override_refusal`] for one analyzed virtual method.
    fn virtual_override_refusal(
        &self,
        analysis: &FnAnalysis,
        fun: &FuncToConvert,
    ) -> Option<ConvertErrorFromCpp> {
        self.override_refusal(
            &analysis.rust_name,
            analysis.returns_reference,
            analysis.unsettled_reference_return.as_ref(),
            analysis
                .passes_specialization_by_value
                .as_ref()
                .or(analysis.passes_specialization_by_rvalue_reference.as_ref()),
            fun,
        )
        .or_else(|| {
            analysis
                .deps
                .iter()
                .find(|dep| self.parse_callback_results.has_internal_linkage(dep))
                .map(|dep| ConvertErrorFromCpp::OverrideNamesInternalType(dep.clone()))
        })
        .or_else(|| self.wrapped_smart_pointer_rvalue_refusal(analysis))
        .or_else(|| {
            analysis
                .param_details
                .iter()
                .any(|pd| pd.conversion.casts_volatile())
                .then_some(ConvertErrorFromCpp::OverrideTakesVolatile)
        })
        // Only an immediate function may override an immediate virtual.
        .or_else(|| {
            fun.facts
                .is_consteval
                .then_some(ConvertErrorFromCpp::ConstevalFunction)
        })
    }

    fn override_refusal(
        &self,
        rust_name: &str,
        returns_reference: bool,
        unsettled_reference_return: Option<&ConvertErrorFromCpp>,
        passes_specialization: Option<&CanonicalTemplate>,
        fun: &FuncToConvert,
    ) -> Option<ConvertErrorFromCpp> {
        let reference_refusal = (returns_reference
            && !matches!(
                self.unsafe_policy,
                UnsafePolicy::ReferencesWrappedAllFunctionsSafe
            ))
        .then(|| {
            unsettled_reference_return.cloned().unwrap_or_else(|| {
                ConvertErrorFromCpp::OverrideReturnsReference(rust_name.to_string())
            })
        });
        reference_refusal
            .or_else(|| passes_specialization.map(CanonicalTemplate::by_value_refusal))
            .or_else(|| {
                receiver_is_refused(fun.facts.object.is_volatile)
                    .then_some(ConvertErrorFromCpp::VolatileMemberFunction)
            })
            .or_else(|| operator_override_refusal(fun))
            .or_else(|| {
                fun.facts
                    .is_final
                    .then_some(ConvertErrorFromCpp::OverrideOfFinal)
            })
    }

    /// Why, under `ReferencesWrappedAllFunctionsSafe`, no Rust subclass may
    /// override a method taking a smart pointer by rvalue reference: the
    /// override would be handed a plain Rust reference to the caller's
    /// pointer, which that mode never creates.
    fn wrapped_smart_pointer_rvalue_refusal(
        &self,
        analysis: &FnAnalysis,
    ) -> Option<ConvertErrorFromCpp> {
        let wrapped = matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        );
        (wrapped
            && analysis.param_details.iter().any(|param| {
                matches!(
                    &param.conversion,
                    TypeConversionPolicy::Whole {
                        cpp: WholeCppConversion::FromPtrToRValueReference { .. },
                        ty,
                        ..
                    } if smart_pointer_bridged_by_value(ty)
                )
            }))
        .then_some(ConvertErrorFromCpp::OverrideOfRValueSmartPointerWhenReferencesWrapped)
    }

    /// Whether a Rust subclass reaches this function through the items
    /// [`Self::analyze_foreign_fn_and_subclasses`] makes for an override: the
    /// overridden virtual method itself, or the `_super` helper on a peer
    /// class which calls the superclass's own implementation of one. Those
    /// items are traits whose methods return plain values.
    ///
    /// A method refused for some other reason is answered for as though it
    /// were not: it is not bound, so what its binding would return is moot.
    fn overridden_from_rust(
        &self,
        kind: &FnKind,
        fun: &FuncToConvert,
        sophistication: TypeConversionSophistication,
        rust_name: &str,
        returns_reference: bool,
        unsettled_reference_return: Option<&ConvertErrorFromCpp>,
    ) -> bool {
        let FnKind::Method {
            impl_for,
            method_kind,
            ..
        } = kind
        else {
            return false;
        };
        if matches!(
            sophistication,
            TypeConversionSophistication::SimpleForSubclasses
        ) {
            // A `_super` helper, or the override's own reading of the method.
            return true;
        }
        // The superclass's binding of a virtual it inherits, which its trait
        // implementations forward to.
        if self
            .inherited_virtual_overrides
            .get(impl_for)
            .is_some_and(|names| names.contains(rust_name))
        {
            return true;
        }
        // The conditions `analyze_foreign_fn_and_subclasses` makes an
        // override under.
        matches!(
            method_kind,
            MethodKind::Virtual(_) | MethodKind::PureVirtual(_)
        ) && self.subclasses_by_superclass(impl_for).next().is_some()
            && self
                .override_refusal(
                    rust_name,
                    returns_reference,
                    unsettled_reference_return,
                    self.specialization_by_value
                        .clone()
                        .or_else(|| self.specialization_by_rvalue_reference.clone())
                        .as_ref(),
                    fun,
                )
                .is_none()
            && override_exception_specification(fun.facts.exception_specification).is_ok()
    }

    #[allow(clippy::if_same_then_else)] // clippy bug doesn't notice the two
                                        // closures below are different.
    fn should_be_unsafe(
        &self,
        param_details: &[ArgumentAnalysis],
        kind: &FnKind,
    ) -> UnsafetyNeeded {
        let unsafest_non_placement_param = UnsafetyNeeded::from_param_details(param_details, true);
        let unsafest_param = UnsafetyNeeded::from_param_details(param_details, false);
        match kind {
            // Trait unsafety must always correspond to the norms for the
            // trait we're implementing.
            FnKind::TraitMethod {
                kind:
                    TraitMethodKind::CopyConstructor
                    | TraitMethodKind::MoveConstructor
                    | TraitMethodKind::Alloc
                    | TraitMethodKind::Dealloc,
                ..
            } => UnsafetyNeeded::Always,
            FnKind::TraitMethod { .. } => match unsafest_param {
                UnsafetyNeeded::Always => UnsafetyNeeded::JustBridge,
                _ => unsafest_param,
            },
            _ if matches!(self.unsafe_policy, UnsafePolicy::AllFunctionsUnsafe) => {
                UnsafetyNeeded::Always
            }
            _ => match unsafest_non_placement_param {
                UnsafetyNeeded::Always => UnsafetyNeeded::Always,
                UnsafetyNeeded::JustBridge => match unsafest_param {
                    UnsafetyNeeded::Always => UnsafetyNeeded::JustBridge,
                    _ => unsafest_non_placement_param,
                },
                UnsafetyNeeded::None => match unsafest_param {
                    UnsafetyNeeded::Always => UnsafetyNeeded::JustBridge,
                    _ => unsafest_param,
                },
            },
        }
    }

    fn add_subclass_constructors(&mut self, apis: ApiVec<FnPrePhase2>) -> ApiVec<FnPrePhase3> {
        let mut results = ApiVec::new();

        // C++ lets no class derive from one whose destructor is `final`.
        let final_destructors: HashSet<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Function {
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::TraitMethod { impl_for, .. },
                            ..
                        },
                    ..
                } if fun.facts.is_final
                    && matches!(
                        fun.facts.special_member,
                        Some(SpecialMemberKind::Destructor)
                    ) =>
                {
                    Some(impl_for.clone())
                }
                _ => None,
            })
            .collect();
        // A virtual `operator=` reaches here as a function; any other only as
        // one its class's details record.
        let virtual_assignment_classes: HashSet<_> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, details, .. }
                    if details
                        .assignment_operators
                        .iter()
                        .any(|o| o.facts.virtualness.is_some())
                        && details
                            .assignment_operators
                            .iter()
                            .all(|o| !matches!(o.facts.cpp_vis, CppVisibility::Private))
                        && !self
                            .parse_callback_results
                            .member_function_templates(&name.name)
                            .iter()
                            .any(|t| {
                                t.name == "operator="
                                    && matches!(t.visibility, CppVisibility::Private)
                            })
                        && !self
                            .parse_callback_results
                            .usings()
                            .in_class(&name.name)
                            .iter()
                            .any(|u| {
                                u.name == "operator="
                                    && matches!(u.visibility, CppVisibility::Private)
                            }) =>
                {
                    Some(name.name.clone())
                }
                _ => None,
            })
            .collect();
        // Pre-assemble a list of superclass destructor visibility, to avoid
        // having to do a O(n^2) nested loop.
        let destructor_visibility_by_class: HashMap<_, _> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Function {
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::TraitMethod { impl_for, .. },
                            // A `= default`ed destructor may have been
                            // withdrawn by `add_constructors_present` as one
                            // C++ actually deletes; it's no use to us then.
                            ignore_reason: Ok(()),
                            ..
                        },
                    ..
                } if matches!(
                    **fun,
                    FuncToConvert {
                        facts: FunctionFacts {
                            special_member: Some(SpecialMemberKind::Destructor),
                            is_deleted: None | Some(Explicitness::Defaulted),
                            ..
                        },
                        ..
                    }
                ) =>
                {
                    Some((impl_for.clone(), fun.facts.cpp_vis))
                }
                _ => None,
            })
            .collect();

        for api in apis.iter() {
            if let Api::Function {
                fun,
                analysis:
                    analysis @ FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: sup,
                                method_kind: MethodKind::Constructor { .. },
                                ..
                            },
                        ..
                    },
                ..
            } = api
            {
                // If we don't have an accessible destructor, then the subclass
                // itself cannot be destroyed, so there is no point synthesizing
                // a constructor for it. Both public and protected destructors
                // are accessible from a subclass's own destructor.
                if !matches!(
                    destructor_visibility_by_class.get(sup),
                    Some(CppVisibility::Public | CppVisibility::Protected)
                ) {
                    continue;
                }

                for sub in self.subclasses_by_superclass(sup) {
                    // Create a subclass constructor. This is a synthesized function
                    // which didn't exist in the original C++.
                    let (subclass_constructor_func, subclass_constructor_name) =
                        create_subclass_constructor(&sub, analysis, sup, fun);
                    self.analyze_and_add(
                        &subclass_constructor_name,
                        subclass_constructor_func.clone(),
                        &mut results,
                        TypeConversionSophistication::Regular,
                        None,
                    );
                }
            }
        }

        // Carry every other API across unchanged, annotating each subclass
        // with what we just learned about its superclass's destructor.
        convert_apis(
            apis,
            &mut results,
            Api::fun_unchanged,
            Api::struct_unchanged,
            Api::enum_unchanged,
            Api::typedef_unchanged,
            |name, superclass, ()| {
                let pure_virtual_overrides = self
                    .pure_virtual_overrides
                    .get(&name.0.name)
                    .cloned()
                    .unwrap_or_default();
                Ok(Box::new(std::iter::once(Api::Subclass {
                    name,
                    analysis: SubclassAnalysis {
                        superclass_destructor_visibility: destructor_visibility_by_class
                            .get(&superclass)
                            .copied(),
                        superclass_destructor_virtual: false,
                        superclass_destructor_calling_convention: CallingConvention::Default,
                        unoverridable_pure_virtual: self
                            .unoverridable_pure_virtuals
                            .get(&superclass)
                            .cloned(),
                        ambiguous_super_call: self.ambiguous_super_calls.get(&superclass).cloned(),
                        pure_virtual_overrides,
                        inherited_unoverridable_pure_virtuals: self
                            .all_unoverridable_pure_virtuals
                            .iter()
                            .chain(
                                self.inherited_override_refusals
                                    .get(&superclass)
                                    .into_iter()
                                    .flatten(),
                            )
                            .cloned()
                            .collect(),
                        superclass_abstract_through_unread_bases: Vec::new(),
                        superclass_is_final: self
                            .parse_callback_results
                            .is_final_class(&superclass),
                        superclass_destructor_final: final_destructors.contains(&superclass),
                        superclass_assignment_using: virtual_assignment_classes
                            .contains(&superclass),
                        override_inherited_refusal: self
                            .override_inherited_refusals
                            .get(&superclass)
                            .cloned(),
                        override_inherited_grants: self
                            .override_inherited_grants
                            .get(&superclass)
                            .cloned()
                            .unwrap_or_default(),
                        inherited_virtuals_left_out: self
                            .inherited_virtuals_left_out
                            .get(&superclass)
                            .into_iter()
                            .flatten()
                            .cloned()
                            .collect(),
                        virtuals_not_overridable: self
                            .virtuals_not_overridable
                            .get(&superclass)
                            .cloned()
                            .unwrap_or_default(),
                        upcasts: self.peer_upcasts(&superclass),
                    },
                    superclass,
                })))
            },
        );

        results
    }

    /// Analyze a given function, and any permutations of that function which
    /// we might additionally generate (e.g. for subclasses.)
    ///
    /// Leaves the [`FnKind::Method::type_constructors`] at its default for [`add_constructors_present`]
    /// to fill out.
    fn analyze_foreign_fn_and_subclasses(
        &mut self,
        name: &ApiName,
        fun: Box<FuncToConvert>,
    ) -> Box<dyn Iterator<Item = Api<FnPrePhase1>>> {
        let (analysis, name) =
            self.analyze_foreign_fn(name, &fun, TypeConversionSophistication::Regular, None);
        let mut results = ApiVec::new();

        // Consider whether we need to synthesize subclass items. Not for a
        // method a `block_functions!` directive names: the trait method a Rust
        // subclass would implement, and the `_super` helper which calls the
        // superclass's own implementation, are both ways of reaching the very
        // function the user asked to have withheld. Nor for one refused
        // because a `returns_borrow_from!` directive covers it: those items
        // are the ones which cannot carry the promise, see
        // `Self::borrow_source_on_subclassed_virtual`.
        //
        // Nor for a method which returns a reference, where a C++ reference is
        // a Rust reference. The override runs against a borrow of the Rust
        // object which its `RefCell` gives out for the call and takes back
        // afterwards, so a reference into that object - which is what the
        // signature says the result is, when the receiver is all there is to
        // borrow from - could not outlive the override which returned it.
        // Where the method takes other references too, nothing says which
        // input the result borrows from, and that is the reason to give. A
        // method the superclass implements is simply left to the superclass.
        // A pure virtual one cannot be: see `unoverridable_pure_virtuals`.
        //
        // Under `ReferencesWrappedAllFunctionsSafe` the override deals in
        // `CppRef`s, which borrow from nothing, and none of this applies.
        // Nor for a method taking or returning a std::map by value, which no
        // override, peer method or `_super` helper may do either, or by
        // rvalue reference, which an override would take by value: left to
        // the superclass, or, for a pure virtual one, refusing the subclass.
        // Nor for a `volatile` method, which an override declared without the
        // qualifier would not override, a `consteval` one, which only an
        // immediate function may override, or a conversion or call operator, which
        // the peer class would have to declare under its C++ name.
        let override_refusal = self.virtual_override_refusal(&analysis, &fun);
        if let (
            FnKind::Method {
                impl_for: sup,
                method_kind: MethodKind::PureVirtual(_),
                ..
            },
            Some(err),
        ) = (&analysis.kind, &override_refusal)
        {
            let unoverridable = UnoverridablePureVirtual {
                method: name.cpp_name().to_string_for_cpp_generation().to_string(),
                err: err.clone(),
            };
            self.all_unoverridable_pure_virtuals
                .push((sup.clone(), unoverridable.clone()));
            self.unoverridable_pure_virtuals
                .entry(sup.clone())
                .or_insert(unoverridable);
        }
        if let (
            FnKind::Method {
                impl_for: sup,
                method_kind: MethodKind::Virtual(_),
                ..
            },
            Some(err),
        ) = (&analysis.kind, &override_refusal)
        {
            if !withheld_from_subclasses(&analysis)
                && self.subclasses_by_superclass(sup).next().is_some()
            {
                self.virtuals_not_overridable
                    .entry(sup.clone())
                    .or_default()
                    .push((analysis.rust_name.clone(), err.clone()));
            }
        }
        let subclass_source = match &analysis.kind {
            FnKind::Method {
                impl_for: sup,
                method_kind: MethodKind::Virtual(_) | MethodKind::PureVirtual(_),
                ..
            } if !withheld_from_subclasses(&analysis) && override_refusal.is_none() => Some(sup),
            _ => None,
        };
        if let Some(sup) = subclass_source {
            self.add_virtual_method_overrides(&name, &fun, &analysis, sup, &mut results);
        }

        results.push(Api::Function {
            fun,
            analysis,
            name,
        });

        Box::new(results.into_iter())
    }

    /// Make the items which let each Rust subclass of `superclass` override
    /// the virtual method `fun`: the override, the `_methods` trait item and,
    /// where C++ lets the peer call the method, the `_super` helper.
    ///
    /// `superclass` declares the method or inherits it, which changes nothing
    /// here: the peer derives from `superclass`, and the `_super` helper calls
    /// `superclass::method`, which C++ resolves to the class declaring it.
    fn add_virtual_method_overrides(
        &mut self,
        name: &ApiName,
        fun: &FuncToConvert,
        analysis: &FnAnalysis,
        superclass: &QualifiedName,
        results: &mut ApiVec<FnPrePhase1>,
    ) {
        let FnKind::Method {
            impl_for: declared_by,
            method_kind:
                MethodKind::Virtual(receiver_mutability) | MethodKind::PureVirtual(receiver_mutability),
            ..
        } = &analysis.kind
        else {
            return;
        };
        let receiver_mutability = *receiver_mutability;
        let (simpler_analysis, _) = self.analyze_foreign_fn(
            name,
            fun,
            TypeConversionSophistication::SimpleForSubclasses,
            Some(analysis.rust_name.clone()),
        );
        let is_pure_virtual = matches!(
            &simpler_analysis.kind,
            FnKind::Method {
                method_kind: MethodKind::PureVirtual(..),
                ..
            }
        );
        // What the override has to say about exceptions, or the reason
        // there is no answer: see `override_exception_specification`. A
        // method with no answer still reserves the `_super` name it would
        // have used below, and leaves it unused: names are minted once for
        // all the subclasses of a superclass and the escape in
        // `get_cpp_super_fn_name` walks further each time, so letting a
        // refusal skip one would move the name a later method gets.
        let exception_specification =
            override_exception_specification(fun.facts.exception_specification);
        // Whether the peer class can offer a `foo_super` helper which
        // calls the superclass's own implementation. A pure virtual
        // method has no such implementation; a `private` one has one
        // the peer isn't allowed to call, even though C++ does let it
        // override the method. `protected` is fine - access from a
        // derived class is precisely what it permits.
        let has_super_helper = !is_pure_virtual
            && !matches!(fun.facts.cpp_vis, CppVisibility::Private)
            // Nobody subclasses this in Rust, so there is no peer class to
            // put a helper on - and naming one anyway would move every
            // later helper's name along for nothing.
            && self.subclasses_by_superclass(superclass).next().is_some();

        // The peer class's method keeps its plain `foo_super` name in
        // Rust - that's what subclass authors write - but in C++ it
        // needs a name which can't collide with the superclass's own
        // virtual methods, which the peer must declare under their
        // real names in order to override them. So the two differ, and
        // cxx bridges them with a #[cxx_name].
        //
        // Named once for all the subclasses of this superclass, not once
        // per subclass: each peer class is a class of its own, so they can
        // share the name, and minting it repeatedly would walk the escape
        // in `get_cpp_super_fn_name` further along every time.
        let super_fn_cpp_name = has_super_helper.then(|| {
            let name = SubclassName::get_cpp_super_fn_name(
                &Namespace::new(),
                &analysis.rust_name,
                |candidate| self.names.is_given(&Scope::PeerMembers, candidate),
            );
            self.names.give(
                &Scope::PeerMembers,
                name.get_final_item(),
                Entry::generated(Kind::Method, Phase::Functions),
            );
            name
        });

        for sub in self.subclasses_by_superclass(superclass) {
            let exception_specification = match &exception_specification {
                Ok(exception_specification) => *exception_specification,
                Err(err) => {
                    results.push(Api::IgnoredItem {
                        name: ApiName::new_in_root_namespace(make_ident(
                            generated_names::member_item(
                                sub.0.name.get_final_item(),
                                name.name.get_final_item(),
                            ),
                        )),
                        err: err.clone(),
                        note: Note::Quiet(Quiet::SubclassMember),
                    });
                    continue;
                }
            };
            // For each subclass, we need to create a plain-C++ method to call its superclass
            // and a Rust/C++ bridge API to call _that_.
            // What we're generating here is entirely about the subclass, so the
            // superclass's namespace is irrelevant. We generate
            // all subclasses in the root namespace.
            let super_fn_rust_name =
                SubclassName::get_super_fn_name(&Namespace::new(), &analysis.rust_name);
            let super_fn_api_name = SubclassName::get_super_fn_name(
                &Namespace::new(),
                &analysis.cxxbridge_name.to_string(),
            );
            let trait_api_name = self.superclass_trait_item_key(superclass, &analysis.rust_name);

            // The override's own signature names these types too, so it
            // has to go wherever they do.
            let mut subclass_fn_deps: Vec<_> = std::iter::once(trait_api_name.clone())
                .chain(simpler_analysis.deps.iter().cloned())
                .collect();
            if let Some(super_fn_cpp_name) = &super_fn_cpp_name {
                // Create a C++ API representing the superclass implementation (allowing
                // calls from Rust->C++)
                let maybe_wrap = create_subclass_fn_wrapper(&sub, super_fn_cpp_name, fun);
                let super_fn_name = ApiName::new_from_qualified_name_and_cpp_name(
                    super_fn_api_name,
                    Some(CppOriginalName::from_final_item_of_generated_cpp_name(
                        super_fn_cpp_name,
                    )),
                );
                let super_fn_call_api_name = self.analyze_and_add(
                    &super_fn_name,
                    maybe_wrap,
                    results,
                    TypeConversionSophistication::SimpleForSubclasses,
                    Some(super_fn_rust_name.get_final_item().to_string()),
                );
                self.super_helpers
                    .entry(name.name.clone())
                    .or_default()
                    .push((superclass.clone(), super_fn_call_api_name.clone()));
                subclass_fn_deps.push(super_fn_call_api_name);
            }

            // Create the Rust API representing the subclass implementation (allowing calls
            // from C++ -> Rust)
            let subclass_fn = create_subclass_function(
                // RustSubclassFn
                &sub,
                &simpler_analysis,
                name,
                receiver_mutability,
                superclass,
                subclass_fn_deps,
                self.unsafe_policy,
                fun.facts.object.ref_qualifier,
                exception_specification,
                fun.facts.calling_convention.clone(),
                super_fn_cpp_name
                    .as_ref()
                    .map(QualifiedName::get_final_ident),
                fun.facts.attributes.is_deprecated(),
                self.config.is_sync_subclass(&sub.id().to_string()),
                fun.facts.attributes.never_returns(),
            );
            if is_pure_virtual {
                self.pure_virtual_overrides
                    .entry(sub.0.name.clone())
                    .or_default()
                    .push(PureVirtualOverride {
                        api: subclass_fn.name().clone(),
                        method: name.cpp_name().to_string_for_cpp_generation().to_string(),
                        declared_by: declared_by.clone(),
                    });
            }
            results.push(subclass_fn);

            // Create the trait item for the <superclass>_methods and <superclass>_supers
            // traits. This is required per-superclass, not per-subclass, so don't
            // create it if it already exists.
            if !self
                .existing_superclass_trait_api_names
                .contains(&trait_api_name)
            {
                self.existing_superclass_trait_api_names
                    .insert(trait_api_name.clone());
                results.push(create_subclass_trait_item(
                    ApiName::new_from_qualified_name(trait_api_name),
                    &simpler_analysis,
                    analysis,
                    receiver_mutability,
                    superclass.clone(),
                    has_super_helper,
                    self.unsafe_policy,
                ));
            }
        }
    }

    /// Let each Rust subclass override the pure virtual methods its superclass
    /// inherits unimplemented, as [`Self::add_virtual_method_overrides`] does
    /// for those the superclass declares, and the other inherited virtual
    /// methods an `override_inherited!` directive names.
    ///
    /// Only those: C++ refuses to create an object of a class leaving a pure
    /// virtual unimplemented, so a subclass of such a superclass is refused
    /// unless it overrides them all, and no subclass which exists without this
    /// changes. An inherited virtual which C++ already implements stays the
    /// superclass's unless a directive names it: overriding it puts every call
    /// of it through Rust.
    ///
    /// An inherited method is overridable in the superclass where C++ name
    /// lookup there finds it in the base declaring it: no class nearer the
    /// superclass declares the name. Its override is made where the superclass
    /// reaches that base through exactly one path, a public one, the method is
    /// not `final`, and its Rust name is neither already in the superclass's
    /// trait nor the name of another member lookup finds in the superclass,
    /// which would take that name there; otherwise the subclass, or the
    /// directive, is refused, saying why.
    ///
    /// Runs once every function has been analyzed, so that the superclass's
    /// own virtual methods have taken their trait names and `_super` names.
    fn add_inherited_virtual_overrides(
        &mut self,
        mut apis: ApiVec<FnPrePhase1>,
    ) -> ApiVec<FnPrePhase1> {
        let superclasses: Vec<QualifiedName> =
            self.subclasses_by_superclass.keys().cloned().collect();
        if superclasses.is_empty() {
            return apis;
        }
        let nested_cpp_names = NestedCppNames::new(self.config, apis.iter().map(Api::name_info));
        let mut requests =
            override_inherited::Requests::new(self.config, &nested_cpp_names, &superclasses);
        let lookup = override_inherited::InheritedLookup::new(
            self.ancestry.clone(),
            self.declared_member_names(&apis),
            &apis,
            self.parse_callback_results.usings(),
            &self.using_declarations_by_base,
        );
        let mut results = ApiVec::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis,
            } = api
            else {
                continue;
            };
            let FnKind::Method {
                impl_for: base,
                method_kind,
                ..
            } = &analysis.kind
            else {
                continue;
            };
            let is_pure = match method_kind {
                MethodKind::PureVirtual(_) => true,
                MethodKind::Virtual(_) => false,
                _ => continue,
            };
            let signature_refusal = analysis
                .ignore_reason
                .as_ref()
                .err()
                .filter(|_| withheld_from_subclasses(analysis))
                .map(|err| err.0.clone())
                .or_else(|| self.virtual_override_refusal(analysis, fun));
            // A pure virtual refused here is already among
            // `all_unoverridable_pure_virtuals`, with its reason.
            if is_pure && signature_refusal.is_some() {
                continue;
            }
            let cpp_name = signature_check::member_key(name, fun);
            for superclass in superclasses.iter().filter(|superclass| *superclass != base) {
                let requested = !is_pure && requests.is_requested(superclass, &cpp_name);
                let found = lookup.find(superclass, &cpp_name);
                // A pure virtual the superclass inherits unsettled from here
                // refuses the subclass, and the reason is the hiding.
                if let (true, MemberLookup::Found(hidden_by), None, None) = (
                    is_pure,
                    &found.lookup,
                    &found.through_using,
                    &found.unfollowed_using,
                ) {
                    if hidden_by != base && reached_at_all(&self.ancestry, superclass, base) {
                        self.inherited_override_refusals
                            .entry(superclass.clone())
                            .or_default()
                            .push((
                                base.clone(),
                                UnoverridablePureVirtual {
                                    method: name
                                        .cpp_name()
                                        .to_string_for_cpp_generation()
                                        .to_string(),
                                    err: ConvertErrorFromCpp::InheritedPureVirtualHidden {
                                        class: base.to_cpp_name(),
                                        hidden_by: hidden_by.to_cpp_name(),
                                    },
                                },
                            ));
                        continue;
                    }
                }
                if !is_pure && !requested {
                    if matches!(&found.lookup, MemberLookup::Found(found) if found == base) {
                        if fun.facts.is_final {
                            self.virtuals_not_overridable
                                .entry(superclass.clone())
                                .or_default()
                                .push((
                                    analysis.rust_name.clone(),
                                    ConvertErrorFromCpp::OverrideInheritedFinal(base.to_cpp_name()),
                                ));
                        } else {
                            self.inherited_virtuals_left_out
                                .entry(superclass.clone())
                                .or_default()
                                .insert(cpp_name.clone());
                        }
                    }
                    continue;
                }
                let declaration = override_inherited::Declaration {
                    base,
                    cpp_name: &cpp_name,
                    rust_name: &analysis.rust_name,
                    is_pure,
                    is_final: fun.facts.is_final,
                };
                let Some(refusal) =
                    self.inherited_lookup_refusal(&lookup, found, &declaration, superclass)
                else {
                    continue;
                };
                match (refusal, &signature_refusal) {
                    (Ok(()), None) => {
                        let made = results.iter().count();
                        self.inherited_virtual_overrides
                            .entry(superclass.clone())
                            .or_default()
                            .insert(analysis.rust_name.clone());
                        self.add_virtual_method_overrides(
                            name,
                            fun,
                            analysis,
                            superclass,
                            &mut results,
                        );
                        if requested {
                            let items: Vec<QualifiedName> = results
                                .iter()
                                .skip(made)
                                .map(|api| api.name().clone())
                                .collect();
                            requests.grant(superclass, &cpp_name, items);
                        }
                    }
                    (Ok(()), Some(err)) => {
                        requests.leave_to_cpp(superclass, &cpp_name, err.clone());
                    }
                    (Err(err), _) if !is_pure => requests.refuse(superclass, &cpp_name, err),
                    (Err(err), _) => {
                        self.inherited_override_refusals
                            .entry(superclass.clone())
                            .or_default()
                            .push((
                                base.clone(),
                                UnoverridablePureVirtual {
                                    method: name
                                        .cpp_name()
                                        .to_string_for_cpp_generation()
                                        .to_string(),
                                    err,
                                },
                            ));
                    }
                }
            }
        }
        let (refusals, grants) =
            requests.settle(|superclass, method| {
                match Self::unanswered_request(&lookup, &apis, superclass, method) {
                    override_inherited::Unanswered::Ambiguous => {
                        self.instantiation_declaring(superclass, method).map_or(
                            override_inherited::Unanswered::Ambiguous,
                            override_inherited::Unanswered::ThroughInstantiation,
                        )
                    }
                    unanswered => unanswered,
                }
            });
        self.override_inherited_refusals = refusals;
        self.override_inherited_grants = grants;
        apis.extend(results.into_iter());
        apis
    }

    /// Whether an inherited virtual method `declaration`, which C++ name
    /// lookup in `superclass` came to as `found`, may be overridden there:
    /// `None` where lookup does not find this declaration, `Some(Ok(()))` where
    /// it may be overridden and otherwise `Some` of the reason it may not.
    fn inherited_lookup_refusal(
        &self,
        lookup: &override_inherited::InheritedLookup,
        found: override_inherited::Found,
        declaration: &override_inherited::Declaration,
        superclass: &QualifiedName,
    ) -> Option<Result<(), ConvertErrorFromCpp>> {
        let override_inherited::Declaration {
            base,
            cpp_name,
            rust_name,
            is_pure,
            is_final,
        } = *declaration;
        let refusal = match found.lookup {
            // Not a base of this superclass, or the name is declared again
            // nearer it.
            MemberLookup::Nothing => return None,
            MemberLookup::Found(found) if found != *base => return None,
            MemberLookup::Ambiguous => {
                if !reached_at_all(&self.ancestry, superclass, base) {
                    return None;
                }
                Some(if is_pure {
                    ConvertErrorFromCpp::InheritedVirtualAmbiguous(base.to_cpp_name())
                } else {
                    ConvertErrorFromCpp::OverrideInheritedAmbiguous
                })
            }
            MemberLookup::Found(_) => {
                // The superclass numbers its overloads afresh, so a member
                // there of the Rust name the base gave this one may take that
                // name, and the trait item would forward to it.
                let rust_name_is_a_member = rust_name != cpp_name
                    && !matches!(lookup.look_up(superclass, rust_name), MemberLookup::Nothing);
                self.inherited_override_refusal(
                    base,
                    superclass,
                    rust_name,
                    rust_name_is_a_member,
                    is_pure,
                )
                .or_else(|| {
                    is_final
                        .then(|| ConvertErrorFromCpp::OverrideInheritedFinal(base.to_cpp_name()))
                })
                .or_else(|| {
                    found
                        .through_using
                        .filter(|(_, visibility)| {
                            !is_pure && matches!(visibility, CppVisibility::Private)
                        })
                        .map(|(class, _)| {
                            ConvertErrorFromCpp::OverrideInheritedPrivateUsing(class.to_cpp_name())
                        })
                })
            }
        };
        Some(refusal.map_or(Ok(()), Err))
    }

    /// How C++ spells a class template instantiation among the bases of
    /// `superclass`, or of a class it derives from, whose template declares a
    /// virtual member `method`.
    fn instantiation_declaring(&self, superclass: &QualifiedName, method: &str) -> Option<String> {
        self.ancestry
            .iter()
            .filter(|(class, ancestry)| {
                ancestry.has_unnamed_base
                    && (*class == superclass || reached_at_all(&self.ancestry, superclass, class))
            })
            .filter_map(|(class, _)| self.parse_callback_results.get_bases(class))
            .flat_map(|bases| &bases.instantiations)
            .filter(|base| matches!(base.kind, InstantiationKind::Implicit))
            .find_map(|base| {
                let template = base.template.as_ref()?;
                self.parse_callback_results
                    .template_member_functions(template)
                    .iter()
                    .any(|member| {
                        member.name == method
                            && matches!(member.kind, CppMethodKind::Virtual { .. })
                    })
                    .then(|| {
                        base.spelling.as_ref().map_or_else(
                            || template.to_cpp_name(),
                            |spelling| spelling.as_str().to_owned(),
                        )
                    })
            })
    }

    /// What C++ name lookup in `superclass` finds for `method`, an
    /// `override_inherited!` request no declaration answered.
    fn unanswered_request(
        lookup: &override_inherited::InheritedLookup,
        apis: &ApiVec<FnPrePhase1>,
        superclass: &QualifiedName,
        method: &str,
    ) -> override_inherited::Unanswered {
        let found = lookup.find(superclass, method);
        if let Some(class) = found.unfollowed_using {
            return override_inherited::Unanswered::UnfollowedUsing(class);
        }
        match found.lookup {
            MemberLookup::Nothing => override_inherited::Unanswered::Nothing,
            MemberLookup::Ambiguous => override_inherited::Unanswered::Ambiguous,
            MemberLookup::Found(found) if found == *superclass => {
                override_inherited::Unanswered::Own
            }
            MemberLookup::Found(found) => {
                let declares_pure = apis.iter().any(|api| {
                    matches!(
                        api,
                        Api::Function {
                            name,
                            fun,
                            analysis: FnAnalysis {
                                kind: FnKind::Method {
                                    impl_for,
                                    method_kind: MethodKind::PureVirtual(_),
                                    ..
                                },
                                ..
                            },
                        } if *impl_for == found && signature_check::member_key(name, fun) == method
                    )
                });
                if declares_pure {
                    override_inherited::Unanswered::OnlyPure(found)
                } else {
                    override_inherited::Unanswered::NotVirtual(found)
                }
            }
        }
    }

    /// Why a virtual method `superclass` inherits from `base`, which name
    /// lookup in `superclass` finds there, cannot be overridden by its Rust
    /// subclasses, if it cannot. `rust_name_is_a_member` says whether name
    /// lookup in `superclass` finds a member named `rust_name`, the Rust name
    /// `base` gave the method, other than the method itself.
    fn inherited_override_refusal(
        &self,
        base: &QualifiedName,
        superclass: &QualifiedName,
        rust_name: &str,
        rust_name_is_a_member: bool,
        is_pure: bool,
    ) -> Option<ConvertErrorFromCpp> {
        let reached_once = reached_exactly_once(&self.ancestry, superclass, base, Inheritance::Any)
            && reached_exactly_once(&self.ancestry, superclass, base, Inheritance::Public);
        if !reached_once {
            return Some(if is_pure {
                ConvertErrorFromCpp::InheritedPureVirtual(base.to_cpp_name())
            } else {
                ConvertErrorFromCpp::OverrideInheritedPath(base.to_cpp_name())
            });
        }
        (rust_name_is_a_member
            || self
                .superclass_trait_item_keys
                .get(&SubclassName::get_trait_api_name(superclass, rust_name))
                .is_some_and(|key| self.existing_superclass_trait_api_names.contains(key)))
        .then(|| ConvertErrorFromCpp::InheritedVirtualNameClash {
            class: base.to_cpp_name(),
            rust_name: rust_name.to_string(),
            superclass: superclass.to_cpp_name(),
        })
    }

    /// Bind, against each class which wrote a `using Base::foo;`, every member
    /// of that base which the declaration makes reachable through it.
    ///
    /// Runs once every class has been through function analysis, because what
    /// the importer declares for itself decides the answer, and a class whose
    /// own methods are still being analyzed cannot be asked.
    ///
    /// A name the base overloads is not called by name here. Which member
    /// `d.foo(args)` selects is C++'s overload resolution to decide, and
    /// neither the parameter types nor their number settle it: a longer
    /// overload may have default arguments which make it callable with fewer,
    /// and two of the same length may differ only in ways which make the call
    /// ambiguous, such as `foo(int)` beside `foo(const int&)`. bindgen reports
    /// how many trailing parameters have defaults but not enough of the types
    /// to tell. Such a set is imported member by member instead, see
    /// [`Self::add_using_declared_families`].
    ///
    /// Beside a member function of the same name in the importer, `d.foo(args)`
    /// would be overload resolution among the importer's members, so the
    /// import calls the member on the receiver cast to the base instead. That
    /// cast needs a public base reached once and a public member. The member
    /// must also not be hidden: C++ hides it behind an own member with the
    /// same parameter-type-list, cv-qualifier and ref-qualifier. Only a
    /// differing parameter count, `...`, constness or pair of ref-qualifiers
    /// proves that none is one; an own C++23 explicit object member function
    /// proves nothing. Anything short of that leaves a note. Both are numbered
    /// after every other method of the importer, see
    /// [`Self::add_imports_beside_own_members`]. An own member function
    /// template is none of these: it never corresponds to the base's
    /// non-template member, so it hides nothing, and the shim passes the base
    /// member's own parameter types, so the non-template wins any tie.
    ///
    /// Member functions are imported, and so are the accessors autocxx gave a
    /// data member of the base, which read and write it on the importer. A
    /// static member is called on the importer, see
    /// [`Self::static_import_call`]. A chain - `C` writing
    /// `using B::foo;` where `B` writes `using A::foo;` - imports `A`'s member
    /// into `C` directly, as bindgen reports no member of `B` for it; see
    /// [`UsingIndex::member_imports`].
    fn add_using_declaration_imports(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> (ApiVec<FnPrePhase1>, BesideOwnMembers) {
        let mut beside_own_members = BesideOwnMembers::default();
        if self.using_declarations_by_base.is_empty() {
            beside_own_members.notes = unanswered_using_notes(
                &apis,
                self.parse_callback_results.usings(),
                &HashSet::new(),
            );
            return (apis, beside_own_members);
        }
        // Each (importer, name) given an import or a note here, so that every
        // other public using-declaration gets a note of its own afterwards.
        let mut answered: HashSet<(QualifiedName, String)> = HashSet::new();

        // The member functions each class declares for itself, by name.
        let types = GeneratedTypes::of(&apis);
        let mut declared: HashMap<(QualifiedName, String), Vec<HidingKey>> = HashMap::new();
        for api in apis.iter() {
            if let Api::Function {
                name,
                fun,
                analysis:
                    analysis @ FnAnalysis {
                        kind: FnKind::Method { impl_for, .. },
                        ..
                    },
            } = api
            {
                declared
                    .entry((impl_for.clone(), signature_check::member_key(name, fun)))
                    .or_default()
                    .push(HidingKey::of(fun, analysis, &types));
            }
        }
        let cpp_spellings = cpp_spellings_of_classes(&apis);

        // How many members of each name a class declares. A name it overloads
        // is a name the shim cannot call by name, see above.
        let mut members_named: HashMap<(QualifiedName, String), usize> = HashMap::new();
        for api in apis.iter() {
            if let Api::Function {
                name,
                fun,
                analysis:
                    FnAnalysis {
                        kind: FnKind::Method { impl_for, .. },
                        ..
                    },
            } = api
            {
                *members_named
                    .entry((impl_for.clone(), signature_check::member_key(name, fun)))
                    .or_default() += 1;
            }
        }

        let mut imports = self.add_using_declared_families(
            &apis,
            &members_named,
            &declared,
            &types,
            &mut answered,
            &mut beside_own_members,
        );
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis:
                    analysis @ FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: base,
                                method_kind:
                                    method_kind @ (MethodKind::Normal
                                    | MethodKind::Virtual(_)
                                    | MethodKind::PureVirtual(_)
                                    | MethodKind::Static),
                            },
                        ignore_reason,
                        ..
                    },
            } = api
            else {
                continue;
            };
            let is_static = matches!(method_kind, MethodKind::Static);
            // A `block_functions!` directive names the member on the class
            // which declares it, and re-exporting it under another class's
            // name would hand back the very thing it withheld. Every other
            // reason a member was discarded is left alone: the import is
            // analyzed afresh and fails the same way, which is what it did
            // before this pass knew about blocking at all.
            if matches!(
                ignore_reason,
                Err(ConvertErrorWithContext(
                    ConvertErrorFromCpp::FunctionBlocked,
                    _
                ))
            ) {
                continue;
            }
            let cpp_name = signature_check::member_key(name, fun);
            // An accessor stands for a data member, which no member function
            // shares a name with: no overload set and no hiding by name apply.
            let accessor = accessed_member(fun).is_some();
            // A static data member's accessors are given on the importer by
            // `static_member_apis`, and nothing else autocxx synthesized is a
            // member of the base.
            if is_static && (accessor || !matches!(fun.provenance, Provenance::Bindgen)) {
                continue;
            }
            // An overload set was imported above.
            if !accessor && members_named.get(&(base.clone(), cpp_name.clone())) != Some(&1) {
                continue;
            }
            for imported in self
                .using_declarations_by_base
                .get(base)
                .into_iter()
                .flatten()
                .filter(|imported| using_declaration_reaches(&imported.name, name, fun))
            {
                let importer = &imported.importer;
                // A class between which declares a member of the name merges it
                // into what it passes on, and that set is no single member.
                if !accessor
                    && imported
                        .through
                        .iter()
                        .any(|class| declared.contains_key(&(class.clone(), cpp_name.clone())))
                {
                    continue;
                }
                answered.insert((importer.clone(), imported.name.clone()));
                // An accessor reads or writes the member on the importer itself,
                // which names it through the declaration; a clash of Rust names
                // is numbered like any other.
                if accessor {
                    imports.push(import_member_into(
                        importer,
                        imported.visibility,
                        name,
                        fun,
                        None,
                    ));
                    continue;
                }
                // A member function template of the name comes in with the
                // member and is never bound.
                let templates: Vec<String> = std::iter::once(base)
                    .chain(imported.through.iter())
                    .flat_map(|class| {
                        self.member_function_templates
                            .get(class)
                            .into_iter()
                            .flatten()
                    })
                    .filter(|member| {
                        member.name == cpp_name
                            && !matches!(member.visibility, CppVisibility::Private)
                            && !matches!(member.kind, CppMethodKind::Constructor)
                    })
                    .map(|member| {
                        format!(
                            "a member function template `{cpp_name}` with {} template parameters of its own",
                            member.template_parameters
                        )
                    })
                    .collect();
                if !templates.is_empty() {
                    beside_own_members.notes.push(MemberNote::on_member(
                        importer.clone(),
                        name.name.get_final_item().to_string(),
                        name.cpp_name_if_present().cloned(),
                        ConvertErrorFromCpp::UsingDeclaredOverloadsLeftOut {
                            base: cpp_spellings
                                .get(base)
                                .cloned()
                                .unwrap_or_else(|| base.to_cpp_name()),
                            left_out: templates.join("; "),
                        },
                    ));
                }
                if is_static {
                    let own = declared.get(&(importer.clone(), cpp_name.clone()));
                    let imported_key = HidingKey::of(fun, analysis, &types);
                    match self.static_import_call(
                        imported,
                        base,
                        &cpp_name,
                        &imported_key,
                        own,
                        false,
                    ) {
                        Ok(call) => {
                            let import =
                                import_member_into(importer, imported.visibility, name, fun, None);
                            self.using_declared_bases
                                .insert(import.0.name.clone(), base.clone());
                            self.using_declared_statics
                                .insert(import.0.name.clone(), call);
                            if own.is_some() {
                                beside_own_members.imports.push(import);
                            } else {
                                imports.push(import);
                            }
                        }
                        Err(why) => {
                            beside_own_members.notes.push(MemberNote::on_member(
                                importer.clone(),
                                name.name.get_final_item().to_string(),
                                name.cpp_name_if_present().cloned(),
                                ConvertErrorFromCpp::UsingDeclaredStaticLeftOut {
                                    base: cpp_spellings
                                        .get(base)
                                        .cloned()
                                        .unwrap_or_else(|| base.to_cpp_name()),
                                    why: why.to_string(),
                                },
                            ));
                        }
                    }
                    continue;
                }
                let Some(own) = declared.get(&(importer.clone(), cpp_name.clone())) else {
                    let import = import_member_into(importer, imported.visibility, name, fun, None);
                    self.using_declared_bases
                        .insert(import.0.name.clone(), base.clone());
                    imports.push(import);
                    continue;
                };
                // Beside an own member, only a call through the base is sure
                // to reach this member.
                let spelling = cpp_spellings.get(base).filter(|_| {
                    matches!(fun.facts.cpp_vis, CppVisibility::Public)
                        && reached_exactly_once(&self.ancestry, importer, base, Inheritance::Public)
                });
                let imported_key = HidingKey::of(fun, analysis, &types);
                let declined = match (spelling, imported_key.receiver_mutability()) {
                    (None, _) => ConvertErrorFromCpp::UsingDeclaredMemberUnreachable {
                        base: cpp_spellings
                            .get(base)
                            .cloned()
                            .unwrap_or_else(|| base.to_cpp_name()),
                    },
                    (Some(spelling), Some(receiver_mutability))
                        if own.iter().all(|own| own.cannot_hide(&imported_key)) =>
                    {
                        beside_own_members.imports.push(import_member_into(
                            importer,
                            imported.visibility,
                            name,
                            fun,
                            Some((base, spelling, &receiver_mutability, BaseCall::ByName)),
                        ));
                        continue;
                    }
                    (Some(spelling), _) => ConvertErrorFromCpp::UsingDeclaredMemberMayBeHidden {
                        base: spelling.clone(),
                    },
                };
                beside_own_members.notes.push(MemberNote::on_member(
                    importer.clone(),
                    name.name.get_final_item().to_string(),
                    name.cpp_name_if_present().cloned(),
                    declined,
                ));
            }
        }

        beside_own_members.notes.extend(unanswered_using_notes(
            &apis,
            self.parse_callback_results.usings(),
            &answered,
        ));
        let mut results = apis;
        for (name, fun) in imports {
            self.analyze_and_add(
                &name,
                fun,
                &mut results,
                TypeConversionSophistication::Regular,
                None,
            );
        }
        (results, beside_own_members)
    }

    /// The members of each overload set a `using Base::foo;` brings in, as
    /// [`Self::add_using_declaration_imports`] imports them: those for a class
    /// declaring none of the name are returned, those beside an own member and
    /// the notes go to `beside_own_members`. Each (importer, name) given
    /// either is added to `answered`.
    ///
    /// A call by name would leave the choice among the set to C++'s overload
    /// resolution, so each member is called through a pointer to member typed
    /// with its exact signature where the importer reaches the base once and
    /// publicly, see [`CppFunctionBody::InheritedOverloadCall`]. Without an own
    /// member of the name the address is taken on the importer, which may name
    /// a `protected` member its declaration makes public; beside one it is
    /// taken on the base, which reaches only a public member, and a member an
    /// own one may hide is left out. A private or protected base cannot take
    /// such a call, so there the member is called by name where no other
    /// declaration of the name in the base accepts its number of arguments
    /// and no member function template shares the name. One note on the
    /// importer lists what is left out of each set, and why.
    fn add_using_declared_families(
        &mut self,
        apis: &ApiVec<FnPrePhase1>,
        members_named: &HashMap<(QualifiedName, String), usize>,
        declared: &HashMap<(QualifiedName, String), Vec<HidingKey>>,
        types: &GeneratedTypes,
        answered: &mut HashSet<(QualifiedName, String)>,
        beside_own_members: &mut BesideOwnMembers,
    ) -> Vec<(ApiName, Box<FuncToConvert>)> {
        let cpp_spellings = cpp_spellings_of_classes(apis);
        let families = self.overload_families(apis, members_named, &cpp_spellings, true);
        let mut arities = family_arities(apis, members_named);
        for (class, members) in &self.member_function_templates {
            for member in members {
                if let Some(arity) = arities.get_mut(&(class.clone(), member.name.clone())) {
                    arity.template = true;
                }
            }
        }
        let mut imports = Vec::new();
        // Per importer and name: the note's names, the base and what is left
        // out, in declaration order.
        let mut pending: HashMap<(QualifiedName, String), PendingFamilyNote> = HashMap::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis:
                    analysis @ FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: base,
                                method_kind,
                            },
                        ..
                    },
            } = api
            else {
                continue;
            };
            let cpp_name = signature_check::member_key(name, fun);
            let key = (base.clone(), cpp_name.clone());
            // A single member function beside a template is called by name,
            // see `add_using_declaration_imports`.
            if members_named.get(&key).is_none_or(|count| *count < 2) {
                continue;
            }
            let (Some(family), Some(base_spelling)) = (families.get(&key), cpp_spellings.get(base))
            else {
                continue;
            };
            for imported in self
                .using_declarations_by_base
                .get(base)
                .into_iter()
                .flatten()
                .filter(|imported| using_declaration_reaches(&imported.name, name, fun))
            {
                let importer = &imported.importer;
                // A class between which declares a member of the name merges
                // it into what it passes on: see `unanswered_using_notes`.
                if imported
                    .through
                    .iter()
                    .any(|class| declared.contains_key(&(class.clone(), cpp_name.clone())))
                {
                    continue;
                }
                answered.insert((importer.clone(), imported.name.clone()));
                let note = pending
                    .entry((importer.clone(), imported.name.clone()))
                    .or_insert_with(|| PendingFamilyNote {
                        ident: name.name.get_final_item().to_string(),
                        cpp_name: name.cpp_name_if_present().cloned(),
                        base: base_spelling.clone(),
                        left_out: family.left_out.clone(),
                    });
                if matches!(method_kind, MethodKind::Static) {
                    // A refused member is listed by the family already.
                    if !matches!(fun.provenance, Provenance::Bindgen)
                        || matches!(fun.facts.is_deleted, Some(Explicitness::Deleted))
                        || matches!(fun.facts.cpp_vis, CppVisibility::Private)
                        || !matches!(
                            analysis.ignore_reason,
                            Ok(())
                                | Err(ConvertErrorWithContext(
                                    ConvertErrorFromCpp::MethodOfNonAllowlistedType,
                                    _
                                ))
                        )
                    {
                        continue;
                    }
                    let own = declared.get(&(importer.clone(), cpp_name.clone()));
                    let imported_key = HidingKey::of(fun, analysis, types);
                    match self.static_import_call(
                        imported,
                        base,
                        &cpp_name,
                        &imported_key,
                        own,
                        true,
                    ) {
                        Ok(call) => {
                            let import =
                                import_member_into(importer, imported.visibility, name, fun, None);
                            self.using_declared_bases
                                .insert(import.0.name.clone(), base.clone());
                            self.using_declared_overloads.insert(
                                import.0.name.clone(),
                                ClangSpelling::new(base_spelling.clone()),
                            );
                            self.using_declared_statics
                                .insert(import.0.name.clone(), call);
                            if own.is_some() {
                                beside_own_members.imports.push(import);
                            } else {
                                imports.push(import);
                            }
                        }
                        Err(why) => note.left_out.push(format!(
                            "`{}`: {why}",
                            described_member(&cpp_name, fun, analysis)
                        )),
                    }
                    continue;
                }
                // The rest the family leaves out is listed already.
                if !matches!(
                    method_kind,
                    MethodKind::Normal | MethodKind::Virtual(_) | MethodKind::PureVirtual(_)
                ) || !matches!(fun.provenance, Provenance::Bindgen)
                    || matches!(fun.facts.is_deleted, Some(Explicitness::Deleted))
                    || matches!(fun.facts.cpp_vis, CppVisibility::Private)
                {
                    continue;
                }
                let member = FamilyMember {
                    name,
                    fun,
                    analysis,
                    base,
                    base_spelling,
                    family,
                    arity: arities.get(&key),
                };
                let own = declared.get(&(importer.clone(), cpp_name.clone()));
                match self.route_family_member(&member, importer, own, &cpp_spellings, types) {
                    FamilyRoute::Imported(call) => {
                        let import = import_member_into(
                            importer,
                            imported.visibility,
                            name,
                            fun,
                            call.as_ref().map(|(receiver_mutability, call)| {
                                (base, base_spelling.as_str(), receiver_mutability, *call)
                            }),
                        );
                        if call.is_none() {
                            self.using_declared_bases
                                .insert(import.0.name.clone(), base.clone());
                            self.using_declared_overloads.insert(
                                import.0.name.clone(),
                                ClangSpelling::new(base_spelling.clone()),
                            );
                        }
                        if own.is_some() {
                            beside_own_members.imports.push(import);
                        } else {
                            imports.push(import);
                        }
                    }
                    FamilyRoute::LeftOut(why) => note.left_out.push(format!(
                        "`{}`: {why}",
                        described_member(&cpp_name, fun, analysis)
                    )),
                    FamilyRoute::Listed => {}
                }
            }
        }
        for ((importer, _), note) in pending {
            if note.left_out.is_empty() {
                continue;
            }
            beside_own_members.notes.push(MemberNote::on_member(
                importer,
                note.ident,
                note.cpp_name,
                ConvertErrorFromCpp::UsingDeclaredOverloadsLeftOut {
                    base: note.base,
                    left_out: note.left_out.join("; "),
                },
            ));
        }
        imports
    }

    /// How a static member of `base` named `cpp_name`, which `imported`'s
    /// using-declaration brings into its importer beside the importer's own
    /// members `own` of the name, is called there, or why it is left out.
    ///
    /// The call names the member on the importer, where the declaration makes
    /// it public: a static member needs no conversion to `base`, so neither a
    /// private base nor a protected member stands in the way. It is by name
    /// where lookup there finds the member alone, and through a pointer typed
    /// with its declaration where it is one of a set, the importer declares
    /// members of the name or a member function template shares it, which a
    /// call by name could reach instead.
    fn static_import_call(
        &self,
        imported: &MemberImport,
        base: &QualifiedName,
        cpp_name: &str,
        imported_key: &HidingKey,
        own: Option<&Vec<HidingKey>>,
        in_set: bool,
    ) -> Result<StaticImport, &'static str> {
        if own.is_some_and(|own| !own.iter().all(|own| own.cannot_hide(imported_key))) {
            return Err("this class declares a member of the name which may hide it");
        }
        let has_template = |class: &QualifiedName| {
            self.member_function_templates
                .get(class)
                .is_some_and(|members| members.iter().any(|member| member.name == cpp_name))
        };
        let alone = own.is_none()
            && !has_template(&imported.importer)
            && !imported.through.iter().any(has_template);
        let exact = in_set || !alone || has_template(base);
        if exact && !self.member_function_address_may_be_taken(base, cpp_name) {
            return Err(
                "autocxx calls it through a pointer typed with its declaration, which selects it among the others of its name, and C++ forbids taking its address",
            );
        }
        Ok(StaticImport {
            base: base.clone(),
            exact,
            alone,
        })
    }

    /// How [`Self::add_using_declared_families`] imports one member of a set
    /// into `importer`, which declares the members `own` of the name.
    fn route_family_member<'s>(
        &self,
        member: &FamilyMember,
        importer: &QualifiedName,
        own: Option<&Vec<HidingKey>>,
        cpp_spellings: &'s HashMap<&QualifiedName, String>,
        types: &GeneratedTypes,
    ) -> FamilyRoute<'s> {
        let FamilyMember {
            name,
            fun,
            analysis,
            base,
            base_spelling,
            family,
            arity,
            ..
        } = member;
        let public_once = reached_exactly_once(&self.ancestry, importer, base, Inheritance::Public);
        let imported_key = HidingKey::of(fun, analysis, types);
        let public = matches!(fun.facts.cpp_vis, CppVisibility::Public);
        match (own, public_once, imported_key.receiver_mutability()) {
            (_, true, Some(_)) if !family.imported.contains(&name.name) => FamilyRoute::Listed,
            // An importer bindgen named nothing for in C++ cannot be named, so
            // the address is taken on the base.
            (None, true, Some(receiver_mutability)) => match cpp_spellings.get(importer) {
                Some(importer_spelling) => FamilyRoute::Imported(Some((
                    receiver_mutability,
                    BaseCall::NamedOnImporter(importer_spelling),
                ))),
                None if public => FamilyRoute::Imported(Some((
                    receiver_mutability,
                    BaseCall::ThroughTypedPointer,
                ))),
                None => FamilyRoute::LeftOut(format!(
                    "autocxx would take its address on {base_spelling}, where code outside may not name a protected member"
                )),
            },
            (Some(_), true, Some(_)) if !public => FamilyRoute::LeftOut(format!(
                "beside this class's own members of the name autocxx takes its address on {base_spelling}, where code outside may not name a protected member"
            )),
            (Some(own), true, Some(receiver_mutability)) => {
                if own.iter().all(|own| own.cannot_hide(&imported_key)) {
                    FamilyRoute::Imported(Some((
                        receiver_mutability,
                        BaseCall::ThroughTypedPointer,
                    )))
                } else {
                    FamilyRoute::LeftOut(
                        "this class declares a member of the name which may hide it".to_string(),
                    )
                }
            }
            // A refused member, a blocked one above all, is listed by the
            // family already.
            (None, false, _)
                if !matches!(
                    analysis.ignore_reason,
                    Ok(())
                        | Err(ConvertErrorWithContext(
                            ConvertErrorFromCpp::MethodOfNonAllowlistedType,
                            _
                        ))
                ) =>
            {
                FamilyRoute::Listed
            }
            (None, false, _) => {
                let accepts = fun.declared_parameters();
                match arity.map(|arity| arity.taking(accepts)) {
                    Some(FamilyCallByName::Unique) => FamilyRoute::Imported(None),
                    Some(FamilyCallByName::Template) => FamilyRoute::LeftOut(format!(
                        "{base_spelling} is no public base reached once, so autocxx would call it by name; a member function template of the name may take that call"
                    )),
                    Some(FamilyCallByName::Shared) | None => FamilyRoute::LeftOut(format!(
                        "{base_spelling} is no public base reached once, so autocxx would call it by name, which another member of the name accepting {} may take",
                        count_of_arguments(accepts)
                    )),
                }
            }
            (Some(_), false, _) => FamilyRoute::LeftOut(format!(
                "beside this class's own members of the name autocxx calls it on the receiver cast to {base_spelling}, which is no public base reached once"
            )),
            (_, true, None) => FamilyRoute::Listed,
        }
    }

    /// The imports and notes [`Self::add_using_declaration_imports`] left for
    /// a class which declares the name itself. Their Rust names are new to
    /// that class, so they are numbered after every name it already had.
    fn add_imports_beside_own_members(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
        beside_own_members: BesideOwnMembers,
    ) -> ApiVec<FnPrePhase1> {
        let mut results = apis;
        for (name, fun) in beside_own_members.imports {
            self.analyze_and_add(
                &name,
                fun,
                &mut results,
                TypeConversionSophistication::Regular,
                None,
            );
        }
        self.file_member_notes(&mut results, beside_own_members.notes);
        results
    }

    /// Bind each public member of each public base class a second time,
    /// against the classes which inherit it.
    ///
    /// C++ calls an inherited member on the derived object - `d.foo()` - and
    /// bindgen reports nothing of the sort: a base arrives as a field and its
    /// members as functions over the base's own type. Where the base is on the
    /// allowlist autocxx generates an upcast and the member can be called on
    /// the result; where it is not, the member is discarded outright as a
    /// `MethodOfNonAllowlistedType` and there is nothing to call at all. That
    /// second case is google/autocxx#197: a virtual function declared on a base
    /// nobody asked autocxx to generate is unreachable from Rust, and the base
    /// cannot be allowlisted into existence by every user who meets one.
    ///
    /// So each member is imported into the deriving class much as a
    /// `using Base::foo;` re-exports one, sharing that pass's
    /// [`import_member_into`]. The shim makes its call on the receiver cast to
    /// the base - `static_cast<const Base&>(d).foo(args)`, see
    /// [`CppFunctionBody::BaseClassMethodCall`] - so the name is looked up in
    /// the class which declared it rather than in the class it is being
    /// reached through. It has to be: several kinds of declaration hide an
    /// inherited member and bindgen reports none of them well enough to be
    /// sure of, a member function template not at all, and a shim written
    /// `d.foo(args)` would then call something other than the member whose
    /// signature became the Rust binding.
    ///
    /// What is left for the rules below is which members are worth binding,
    /// which is C++'s question all the same: bind one only where `d.foo(args)`
    /// would have reached it, so that Rust says what C++ says. That means
    ///
    /// - the base is *one* subobject of the deriving class, reached over
    ///   public inheritance. Those are two questions, and both are asked: a
    ///   second path is a second subobject, which C++ rejects the conversion
    ///   to however that path is inherited, and a path which is not public is
    ///   not a conversion an outside caller may make at all. Two paths meeting
    ///   at a *virtual* base share one subobject, which counts once. A path
    ///   through a base bindgen could not name is declined, which may lead to
    ///   the same class again and would make the count an undercount rather
    ///   than an answer.
    /// - the name resolves, by C++'s own member lookup, to this base and
    ///   nothing else. A member the deriving class declares hides the
    ///   inherited one; so does one an intermediate class declares; and a name
    ///   two unrelated bases both declare makes the call ambiguous rather than
    ///   choosing. Lookup runs over *every* base, public or not, because C++
    ///   looks a name up before it asks whether the caller may have it.
    ///   bindgen does not report every kind of declaration well enough for
    ///   this to be exhaustive - an anonymous union's members, an unnamed
    ///   enum's enumerators and a member function template are each invisible
    ///   here - so a hidden member is sometimes bound anyway. It is bound
    ///   correctly, the shim's cast settling what it calls, and it is bound
    ///   under a name C++ would have read as the hiding declaration's: more
    ///   than the C++ author exposed, never something other than what it says.
    /// - the base is a class bindgen reported a C++ name for, since that name
    ///   is what the cast has to write. A class it named nothing for is one
    ///   C++ hid - a private nested class, say - whose public members remain
    ///   callable on a derived object which nothing outside may cast.
    /// - the base writes no `using Other::foo;` of its own. Such a declaration
    ///   merges another class's members of that name into the base's, and
    ///   bindgen reports it without saying which members it brings in, so
    ///   nothing here could say what of the set was left out. One written
    ///   further down the ancestry needs no rule of its own: where the
    ///   preceding pass could bind it, it is a member function of the class
    ///   which wrote it and the lookup above stops there.
    ///
    /// A name the base declares one member function of, and no member function
    /// template, is called by name on the cast. A name it declares several
    /// member functions of, static ones and templates counted, is an overload
    /// set, and a call by name would leave the choice to C++'s overload
    /// resolution, which bindgen reports too little for: not enough of the
    /// types. So
    /// each member of a set is called through a pointer to member typed with
    /// that member's own signature, see
    /// [`CppFunctionBody::InheritedOverloadCall`], and only a member whose
    /// signature can be written exactly is imported. The family of the name
    /// is every declaration of it in the base:
    ///
    /// - counted out, and not mentioned in the note: members which are not
    ///   public, deleted members and methods autocxx synthesized, none of
    ///   which a caller of the deriving class could reach;
    /// - imported: each public instance member function with an exact
    ///   signature (see [`member_signature`]) which autocxx did not refuse on
    ///   the base, unless another member's signature is written the same way;
    /// - left out, and listed with why: static members, member function
    ///   templates, `volatile`, `&&`-qualified and variadic members, members
    ///   with an explicit object parameter, members autocxx refused on the
    ///   base, members whose signature has no exact spelling and members
    ///   spelled alike.
    ///
    /// The imports are numbered on the deriving class like its own overloads,
    /// in the base's declaration order, and a numbered import never takes a
    /// name any member of the deriving class or of a base it imports from
    /// already has in C++. Each one's doc comment gives the signature it binds.
    ///
    /// A merged name, and a set with anything left out, leave one note on the
    /// deriving class rather than nothing, a set left wholly out too: the name, or part of it, would
    /// otherwise vanish from the deriving class with no sign that C++ declares
    /// it, where the other rules each leave something the reader can see - a
    /// member which hides it, a second subobject, a base they cannot name.
    ///
    /// Only public members are imported, and only member functions: a static
    /// member's call needs no receiver and so needs a shim of a different
    /// shape, and a data member is not a function. A member autocxx discarded
    /// for a reason of its own - a parameter it could not convert, say - is
    /// left discarded, since importing it would only fail the same way against
    /// the deriving class. Being a method of a class off the allowlist is the
    /// one such reason this overrides, that being the whole point.
    ///
    /// Running after [`Self::add_using_declaration_imports`] is what keeps the
    /// two from binding one member twice: a name that pass imported is a name
    /// the importing class now declares, so lookup stops there.
    ///
    /// A pure virtual member imported this way is the binding a subclassed
    /// deriving class's traits forward to where its subclasses override it:
    /// see [`Self::add_inherited_virtual_overrides`].
    fn add_inherited_member_imports(&mut self, apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase1> {
        // The classes which might import something, in API order.
        let importers: Vec<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } => Some(&name.name),
                _ => None,
            })
            .filter(|name| {
                self.ancestry
                    .get(*name)
                    .is_some_and(|ancestry| !ancestry.public_bases.is_empty())
            })
            // A class off the allowlist has its own members discarded, so an
            // imported one would be discarded too; and a generic class and a
            // class standing in for one of cxx's own types each refuse every
            // method they are given.
            .filter(|name| {
                self.is_on_allowlist(name)
                    && !self.is_generic_type(name)
                    && known_types().is_cxx_acceptable_receiver(name)
            })
            .cloned()
            .collect();
        if importers.is_empty() {
            return apis;
        }

        // How many member *functions* each class declares of each name, which
        // is what says an overload set cannot be imported; and the names it
        // merges with a using-declaration, which is what says the members of
        // that name cannot be enumerated at all.
        let mut member_functions: HashMap<(QualifiedName, String), usize> = HashMap::new();
        let mut merged_names: HashSet<(QualifiedName, String)> = HashSet::new();
        // The Rust name each method of each class asks for.
        let mut base_method_names: HashMap<QualifiedName, Vec<String>> = HashMap::new();
        for api in apis.iter() {
            match api {
                Api::Function {
                    name,
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::Method { impl_for, .. },
                            ..
                        },
                } => {
                    base_method_names
                        .entry(impl_for.clone())
                        .or_default()
                        .push(self.ideal_rust_name_of(name, fun));
                    *member_functions
                        .entry((impl_for.clone(), signature_check::member_key(name, fun)))
                        .or_default() += 1;
                }
                // A using-declaration's members of its name are not all the
                // class's own, so the class is one no member of that name may
                // be imported from: which of a merged set a call selects is no
                // more answerable than which of an overload set.
                Api::Struct { name, .. } => {
                    for using in self.parse_callback_results.usings().in_class(&name.name) {
                        merged_names.insert((name.name.clone(), using.name.clone()));
                    }
                }
                _ => {}
            }
        }
        let (declared_names, flat_scope) = self.declared_member_names(&apis);

        let nameable_classes = cpp_spellings_of_classes(&apis);
        let families = self.overload_families(&apis, &member_functions, &nameable_classes, false);
        let mut imports = Vec::new();
        let mut numbered_last = Vec::new();
        // One note per family which was not imported, left in its place on
        // the deriving class. The reason carries the base's C++ spelling, a
        // nested base's bindgen identifier naming nothing in C++.
        let mut declined_notes: Vec<MemberNote> = Vec::new();
        let mut noted: HashSet<(QualifiedName, CppOriginalName)> = HashSet::new();
        // Each deriving class and a base it imports something from.
        let mut sources: HashSet<(QualifiedName, QualifiedName)> = HashSet::new();
        // Whether `derived` reaches `base` once, publicly, and the name
        // resolves there.
        let inherits_name = |derived: &QualifiedName, base: &QualifiedName, cpp_name: &str| {
            derived != base
                && reached_exactly_once(&self.ancestry, derived, base, Inheritance::Any)
                && reached_exactly_once(&self.ancestry, derived, base, Inheritance::Public)
                && matches!(
                    look_up_member(
                        &self.ancestry,
                        &declared_names,
                        &flat_scope,
                        derived,
                        cpp_name
                    ),
                    MemberLookup::Found(found) if found == *base
                )
        };
        // For each conversion operator of a base not imported onto a deriving
        // class.
        let mut conversion_notes: Vec<MemberNote> = Vec::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis:
                    FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: base,
                                method_kind:
                                    MethodKind::Normal
                                    | MethodKind::Virtual(_)
                                    | MethodKind::PureVirtual(_),
                            },
                        ignore_reason,
                        param_details,
                        rust_name,
                        unbounded_reference_return,
                        ..
                    },
            } = api
            else {
                continue;
            };
            if !matches!(fun.facts.cpp_vis, CppVisibility::Public) {
                continue;
            }
            // A member returning a reference with nothing to borrow from was
            // once refused, and a refused member takes no name here, so it is
            // numbered after the rest: no name one of them had moves.
            let imports = if unbounded_reference_return.is_some() {
                &mut numbered_last
            } else {
                &mut imports
            };
            // Only a member C++ declared. The shim calls the member by name on
            // the base, and a method autocxx synthesized has no member of that
            // name for it to call: a field accessor is named after a *data*
            // member, and `static_cast<const Base&>(self).b(...)` on one is
            // "called object type is not a function". An inherited field is
            // therefore read through the base rather than through the derived
            // class - the accessor exists on the base, and the upcast is how
            // to reach it.
            if !matches!(fun.provenance, Provenance::Bindgen) || fun.facts.object.explicit_object {
                continue;
            }
            // The receiver the base declared the member with, which is the
            // receiver the shim takes and so the constness its cast needs.
            let Some((_, receiver_mutability)) = param_details
                .first()
                .and_then(|param| param.self_type.as_ref())
            else {
                continue;
            };
            if !matches!(
                ignore_reason,
                Ok(())
                    | Err(ConvertErrorWithContext(
                        ConvertErrorFromCpp::MethodOfNonAllowlistedType,
                        _
                    ))
            ) {
                continue;
            }
            let Some(base_cpp_spelling) = nameable_classes.get(base) else {
                continue;
            };
            let cpp_name = signature_check::member_key(name, fun);
            // A name the base declares one member of is called by name; each
            // member of a family through a pointer of its own type.
            if !member_functions.contains_key(&(base.clone(), cpp_name.clone())) {
                continue;
            }
            // A using-declaration in the base merges members its own base
            // declares under this name into the base's set, which counting
            // will not find, bindgen reporting the declaration without saying
            // what it names. A note rather than a silence.
            let merged = merged_names.contains(&(base.clone(), cpp_name.clone()));
            let family = families.get(&(base.clone(), cpp_name.clone()));
            for derived in &importers {
                // One base subobject, publicly reached: neither question
                // answers the other. Two paths make two subobjects whatever
                // their access, and one public path may still leave a second
                // subobject sitting behind a private one. And the name has to
                // resolve to the base.
                if !inherits_name(derived, base, &cpp_name) {
                    // A diamond: lookup finds the one class, and C++ the call
                    // ambiguous between its subobjects.
                    let several = derived != base
                        && ancestor_subobjects(&self.ancestry, derived, base, Inheritance::Any)
                            .is_some_and(|subobjects| subobjects > 1)
                        && matches!(
                            look_up_member(
                                &self.ancestry,
                                &declared_names,
                                &flat_scope,
                                derived,
                                &cpp_name
                            ),
                            MemberLookup::Found(found) if found == *base
                        );
                    let original = name.cpp_name_if_present();
                    if several
                        && original.is_none_or(|original| {
                            noted.insert((derived.clone(), original.clone()))
                        })
                    {
                        declined_notes.push(MemberNote::on_member(
                            derived.clone(),
                            name.name.get_final_item().to_string(),
                            original.cloned(),
                            ConvertErrorFromCpp::InheritedFromSeveralSubobjects {
                                base: base_cpp_spelling.clone(),
                            },
                        ));
                    }
                    continue;
                }
                // Not imported: bindgen names every conversion function alike,
                // so the counting and hiding above, which go by name, do not
                // tell one from another.
                if let Some(target) = fun.facts.conversion_target() {
                    conversion_notes.push(MemberNote::on_conversion(
                        derived.clone(),
                        rust_name.clone(),
                        ConvertErrorFromCpp::InheritedConversionOperator {
                            base: base_cpp_spelling.clone(),
                            target: target.written.clone(),
                        },
                    ));
                    continue;
                }
                if merged {
                    // One note for the name, not one per member: the outer
                    // loop reaches this once for each member of the set.
                    let original = name.cpp_name_if_present();
                    if original
                        .is_none_or(|original| noted.insert((derived.clone(), original.clone())))
                    {
                        declined_notes.push(MemberNote::on_member(
                            derived.clone(),
                            name.name.get_final_item().to_string(),
                            original.cloned(),
                            ConvertErrorFromCpp::InheritedMergedName {
                                base: base_cpp_spelling.clone(),
                            },
                        ));
                    }
                    continue;
                }
                sources.insert((derived.clone(), base.clone()));
                if let Some(family) = family {
                    if family.imported.contains(&name.name) {
                        imports.push(import_member_into(
                            derived,
                            CppVisibility::Public,
                            name,
                            fun,
                            Some((
                                base,
                                base_cpp_spelling,
                                receiver_mutability,
                                BaseCall::ThroughTypedPointer,
                            )),
                        ));
                    }
                    continue;
                }
                imports.push(import_member_into(
                    derived,
                    CppVisibility::Public,
                    name,
                    fun,
                    Some((
                        base,
                        base_cpp_spelling,
                        receiver_mutability,
                        BaseCall::ByName,
                    )),
                ));
            }
        }

        // The note for each family with anything left out, on each class
        // which inherits the name from the base: made from the family rather
        // than from what was imported, so a family nothing of which was
        // imported has one too.
        for ((base, cpp_name), family) in &families {
            if family.left_out.is_empty()
                || merged_names.contains(&(base.clone(), cpp_name.clone()))
            {
                continue;
            }
            let Some(base_cpp_spelling) = nameable_classes.get(base) else {
                pass_over(
                    &format_args!("{}::{cpp_name}", base.to_cpp_name()),
                    Quiet::UnnamedBase,
                );
                continue;
            };
            for derived in importers
                .iter()
                .filter(|derived| inherits_name(derived, base, cpp_name))
            {
                let (ident, original) = family.note_name.as_ref().map_or_else(
                    || (cpp_name.clone(), None),
                    |(ident, original)| (ident.clone(), Some(original)),
                );
                if original.is_none_or(|original| noted.insert((derived.clone(), original.clone())))
                {
                    declined_notes.push(MemberNote::on_member(
                        derived.clone(),
                        ident,
                        original.cloned(),
                        ConvertErrorFromCpp::InheritedOverloadsLeftOut {
                            base: base_cpp_spelling.clone(),
                            left_out: family.left_out.join("; "),
                        },
                    ));
                }
            }
        }

        imports.extend(numbered_last);

        // Before any import is numbered, every name its class will hold from
        // C++ is reserved there: each import's own, and each member and data
        // member of the bases imported from. A numbered import then takes
        // only a name nothing from C++ asked for.
        for (name, fun) in &imports {
            if let Some(derived) = &fun.self_ty {
                let ideal = self.ideal_rust_name_of(name, fun);
                self.reserve_on(derived, &ideal);
            }
        }
        for (derived, base) in &sources {
            let names: Vec<String> = declared_names
                .get(base)
                .into_iter()
                .flatten()
                .cloned()
                .chain(base_method_names.get(base).into_iter().flatten().cloned())
                .collect();
            for name in names {
                self.reserve_on(derived, &name);
            }
        }

        let mut results = apis;
        for (name, fun) in imports {
            self.analyze_and_add(
                &name,
                fun,
                &mut results,
                TypeConversionSophistication::Regular,
                None,
            );
        }
        self.file_member_notes(&mut results, declined_notes);
        self.file_member_notes(&mut results, conversion_notes);
        results
    }

    /// Reserve `name` among the methods of `class`, so that no overload
    /// numbered there takes it.
    fn reserve_on(&mut self, class: &QualifiedName, name: &str) {
        let entry = Entry::from_cpp(Kind::Method, Phase::Functions, name, Some(name));
        self.names.reserve(&Scope::members_of(class), name, entry);
    }

    /// Every member name each class declares, which is what hides an inherited
    /// one, with the names of the items bindgen put beside the classes: see
    /// [`look_up_member`].
    fn declared_member_names(
        &self,
        apis: &ApiVec<FnPrePhase1>,
    ) -> (HashMap<QualifiedName, HashSet<String>>, HashSet<String>) {
        let mut declared_names: HashMap<QualifiedName, HashSet<String>> = HashMap::new();
        // Each class by the C++ scope its nested items are reported under.
        // Keyed by namespace too: a C++ name reported for an item carries the
        // enclosing types but not the enclosing namespaces, so `n::D` and
        // `m::D` are both reported as `D`.
        let classes_by_cpp_scope: HashMap<(&Namespace, String), &QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } => Some((
                    (
                        name.name.get_namespace(),
                        name.cpp_name().to_string_for_cpp_generation().to_string(),
                    ),
                    &name.name,
                )),
                _ => None,
            })
            .collect();
        for api in apis.iter() {
            match api {
                Api::Function {
                    name,
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::Method { impl_for, .. },
                            ..
                        },
                } => {
                    declared_names
                        .entry(impl_for.clone())
                        .or_default()
                        .insert(signature_check::member_key(name, fun));
                }
                Api::Struct {
                    name,
                    analysis:
                        PodAnalysis {
                            field_info,
                            bitfields,
                            ..
                        },
                    ..
                } => {
                    let names = declared_names.entry(name.name.clone()).or_default();
                    for member in field_info
                        .iter()
                        .filter_map(|field| field.name.as_deref())
                        .chain(bitfields.iter().filter_map(|member| member.name.as_deref()))
                    {
                        // Under bindgen's spelling, plus the same without a
                        // trailing underscore, which is how bindgen spells a
                        // member C++ named after a Rust keyword. Guessing
                        // wrong here only ever declines an import.
                        names.insert(member.to_string());
                        if let Some(unmangled) = member.strip_suffix('_') {
                            names.insert(unmangled.to_string());
                        }
                    }
                    // A using-declaration declares the name in the class which
                    // wrote it, whatever the preceding pass was able to make of
                    // it.
                    for using in self.parse_callback_results.usings().in_class(&name.name) {
                        names.insert(using.name.clone());
                    }
                }
                Api::Enum { name, item, .. } if !self.scoped_enums.contains(&name.name) => {
                    // An unscoped enumerator is a member of the class the enum
                    // is nested in, and hides an inherited function of its
                    // name. bindgen reports the enum's own name qualified by
                    // that class, which is how the class is found.
                    //
                    // A *scoped* enum's enumerators are not members of the
                    // enclosing class and hide nothing, so this arm passes one
                    // by. Which kind of enum C++ declared is not in bindgen's
                    // output - the two generate the same Rust - and reaches us
                    // through `ParseCallbacks::denote_scoped_enum`.
                    let enclosing = name
                        .cpp_name_if_present()
                        .and_then(|cpp_name| cpp_name.enclosing_cpp_scope())
                        .and_then(|scope| {
                            classes_by_cpp_scope
                                .get(&(name.name.get_namespace(), scope.to_string()))
                        });
                    if let Some(class) = enclosing {
                        declared_names.entry((*class).clone()).or_default().extend(
                            item.enumerators()
                                .iter()
                                .map(std::string::ToString::to_string),
                        );
                    }
                }
                _ => {}
            }
        }
        // Everything else a class declares, found by the name bindgen gave it:
        // a member of class `X` lands in the enclosing mod as `X_member`, so
        // that is where a nested type, a nested enum or a static data member
        // which hides an inherited function is to be found. Items which carry
        // a C++ name of their own are asked instead, since an unrelated
        // `X_member` written that way in C++ says so and is nobody's member;
        // it is the ones bindgen named for itself which follow the convention.
        let flat_scope: HashSet<String> = apis
            .iter()
            .filter(|api| {
                api.name_info()
                    .cpp_name_if_present()
                    .is_none_or(CppOriginalName::is_nested)
            })
            .map(|api| api.name().to_string())
            .collect();
        (declared_names, flat_scope)
    }

    /// What [`Self::add_inherited_member_imports`] does with each name a base
    /// declares several member functions of: which of them it imports and
    /// what of the name it leaves out. See there for the rules. With
    /// `protected_too`, as for a using-declaration which makes the name
    /// public, a `protected` member counts as a public one.
    fn overload_families(
        &self,
        apis: &ApiVec<FnPrePhase1>,
        member_functions: &HashMap<(QualifiedName, String), usize>,
        nameable_classes: &HashMap<&QualifiedName, String>,
        protected_too: bool,
    ) -> HashMap<(QualifiedName, String), OverloadFamily> {
        let reachable = |visibility: CppVisibility| match visibility {
            CppVisibility::Public => true,
            CppVisibility::Protected => protected_too,
            CppVisibility::Private => false,
        };
        let mut families: HashMap<(QualifiedName, String), OverloadFamily> = HashMap::new();
        // Member function templates of each name, which arrive apart from the
        // functions and make a family with one of them.
        let mut templates: HashMap<(QualifiedName, String), usize> = HashMap::new();
        for (base, members) in &self.member_function_templates {
            for member in members
                .iter()
                .filter(|member| !matches!(member.kind, CppMethodKind::Constructor))
            {
                *templates
                    .entry((base.clone(), member.name.clone()))
                    .or_default() += 1;
            }
        }
        // Each member's type as spelled, and the members spelled that way.
        let mut spellings: HashMap<(QualifiedName, String), HashMap<String, Vec<QualifiedName>>> =
            HashMap::new();
        for api in apis.iter() {
            let Api::Function {
                name,
                fun,
                analysis:
                    analysis @ FnAnalysis {
                        kind:
                            FnKind::Method {
                                impl_for: base,
                                method_kind,
                            },
                        ..
                    },
            } = api
            else {
                continue;
            };
            let cpp_name = signature_check::member_key(name, fun);
            let key = (base.clone(), cpp_name.clone());
            let declarations = member_functions.get(&key).copied().unwrap_or_default()
                + templates.get(&key).copied().unwrap_or_default();
            if declarations < 2 {
                continue;
            }
            let family = families.entry(key.clone()).or_default();
            if family.note_name.is_none() {
                family.note_name = name
                    .cpp_name_if_present()
                    .map(|original| (name.name.get_final_item().to_string(), original.clone()));
            }
            // Nothing outside the class may call a member which is not
            // public, nor anything a deleted one, and a method autocxx
            // synthesized is no member at all.
            if !reachable(fun.facts.cpp_vis) || !matches!(fun.provenance, Provenance::Bindgen) {
                continue;
            }
            let described = described_member(&cpp_name, fun, analysis);
            // A using-declaration names these for the reader, so its note
            // says what became of them; an inherited set's need not.
            let unbound = if matches!(fun.facts.is_deleted, Some(Explicitness::Deleted)) {
                Some("it is deleted")
            } else if fun.facts.conversion_target().is_some() {
                Some(
                    "it is a conversion function, which autocxx imports through a using-declaration only as the one member of its name",
                )
            } else {
                None
            };
            if let Some(why) = unbound {
                if protected_too {
                    family.left_out.push(format!("`{described}`: {why}"));
                }
                continue;
            }
            let refusal = match &analysis.ignore_reason {
                Ok(())
                | Err(ConvertErrorWithContext(
                    ConvertErrorFromCpp::MethodOfNonAllowlistedType,
                    _,
                )) => None,
                Err(ConvertErrorWithContext(err, _)) => Some(err),
            };
            let why = match (method_kind, &analysis.member_signature, refusal) {
                (MethodKind::Static, _, _) if !protected_too => {
                    Some("a static member function".to_string())
                }
                // Called on the importer, see `static_import_call`.
                (MethodKind::Static, _, None) => None,
                (
                    _,
                    Err(
                        inexact @ (InexactSignature::VolatileMember
                        | InexactSignature::RValueQualified
                        | InexactSignature::Variadic
                        | InexactSignature::ExplicitObject),
                    ),
                    _,
                ) => Some(inexact.to_string()),
                (_, _, Some(err)) => Some(format!(
                    "autocxx does not bind it on {}: {err}",
                    nameable_classes
                        .get(base)
                        .cloned()
                        .unwrap_or_else(|| base.to_cpp_name())
                )),
                (_, Err(inexact), None) => Some(inexact.to_string()),
                (_, Ok(signature), None) => {
                    spellings
                        .entry(key)
                        .or_default()
                        .entry(signature.spelled.clone())
                        .or_default()
                        .push(name.name.clone());
                    None
                }
            };
            if let Some(why) = why {
                family.left_out.push(format!("`{described}`: {why}"));
            }
        }
        // A pointer typed with one spelling selects one member, so two members
        // spelled alike cannot both be the one it selects.
        for (key, by_spelling) in spellings {
            let family = families.entry(key).or_default();
            for (spelled, members) in by_spelling {
                if members.len() == 1 {
                    family.imported.extend(members);
                } else {
                    family.left_out.push(format!(
                        "{} members whose type autocxx can only write as `{spelled}`",
                        members.len()
                    ));
                }
            }
        }
        // Member function templates arrive apart from the functions.
        for ((base, cpp_name), family) in &mut families {
            for member in self
                .member_function_templates
                .get(base)
                .into_iter()
                .flatten()
                .filter(|member| {
                    member.name == *cpp_name
                        && reachable(member.visibility)
                        && !matches!(member.kind, CppMethodKind::Constructor)
                })
            {
                family.left_out.push(format!(
                    "a member function template `{cpp_name}` with {} template parameters of its own",
                    member.template_parameters
                ));
            }
        }
        families
    }

    /// File each note on the class it is about, in place of the binding, or
    /// say why it goes without one. Run after the imports, so that a name the
    /// class did take is numbered before a note asks the same overload tracker
    /// for one.
    fn file_member_notes(&mut self, results: &mut ApiVec<FnPrePhase1>, notes: Vec<MemberNote>) {
        self.note_items(results);
        for note in notes {
            let (stem_ident, rust_name, cpp_name) = match &note.named {
                MemberNoteName::Rust(rust_name) => (rust_name.clone(), rust_name.clone(), None),
                MemberNoteName::Cpp { cpp_name: None, .. } => {
                    note.pass_over(Quiet::MemberWithoutCppName);
                    continue;
                }
                MemberNoteName::Cpp {
                    ident,
                    cpp_name: Some(cpp_name),
                } => {
                    let Some(rust_name) = note_rust_name(cpp_name) else {
                        note.pass_over(Quiet::MemberNameNotAnIdentifier);
                        continue;
                    };
                    (ident.clone(), rust_name, Some(cpp_name.clone()))
                }
            };
            let MemberNote { class, reason, .. } = note;
            let stem = generated_names::member_item(class.get_final_item(), &stem_ident);
            let item = self.allocate_note_item(class.get_namespace(), &stem);
            // No declaration key: the note stands for a whole family of the
            // name, not any one declaration of it.
            let (rust_name, _) = self.get_overload_name(
                class.get_namespace(),
                class.get_final_item(),
                rust_name,
                None,
            );
            let ctx = self.error_context_for_method(&class, &rust_name);
            results.push(Api::IgnoredItem {
                name: ApiName::new_from_qualified_name_and_cpp_name(item, cpp_name),
                err: reason,
                note: Note::Stub(ctx),
            });
        }
    }

    /// Bind the member functions of each `instantiable!` concrete template
    /// instantiation, which C++ calls on the instantiation itself - `a.foo()` -
    /// and bindgen generates nothing whatsoever for.
    ///
    /// bindgen discards a class template's member functions while parsing,
    /// because there is no monomorphization for it to emit code for, and it
    /// reports nothing at all about a specialization. So an instantiation
    /// arrived with no methods however many the template declares: that is the
    /// method half of google/autocxx#723, which the constructor work beside it
    /// does not reach. `denote_template_member_function` now reports the
    /// template's members, and each is bound here as a method of the
    /// instantiation with a C++ shim of autocxx's own to make the call.
    ///
    /// Unlike the inherited-member shims above, the shim calls the member on the
    /// receiver itself rather than on a cast to anything: the receiver is an
    /// instantiation of the very class which declares the member - see
    /// [`instantiated_template`], which is what makes that true - so there is
    /// nothing to cast to, and nothing the class declares beside the member can
    /// resolve under its name, C++ having refused the class if it could.
    ///
    /// Only where the user wrote `instantiable!`, as for the constructors and
    /// for the same reason: autocxx cannot inspect a specialization, so what it
    /// generates for one is claimed rather than found and the C++ compiler is
    /// the only arbiter. What is claimed here is narrower than a constructor -
    /// that the instantiation has the member the template declares, which an
    /// explicit specialization may contradict - but it is the same kind of
    /// claim, so it takes the same permission.
    ///
    /// Constructors and the destructor are reported too, and are left alone
    /// here: an instantiation's special members are `instantiable!`'s own
    /// business (see `find_constructors_present`), and binding the ones the
    /// template declares would first have to decide which of them the
    /// specialization has, which is the question that directive exists to
    /// answer.
    fn add_template_instantiation_members(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> ApiVec<FnPrePhase1> {
        // What to do with each member, in the order the members were declared,
        // because that is the order the overload tracker has to number them in.
        enum Member {
            Bind(ApiName, Box<FuncToConvert>, QualifiedName, String),
            Refuse(ApiName, QualifiedName, String, ConvertErrorFromCpp),
        }

        if self.instantiable_concrete_types.is_empty() {
            return apis;
        }
        let mut members_to_add = Vec::new();
        let mut operator_names = Vec::new();
        let mut withheld_operators = Vec::new();
        self.names.forget_items();
        self.names.note_items(apis.iter(), Phase::Functions);
        for api in apis.iter() {
            let Api::ConcreteType {
                name,
                rs_definition,
                cpp_definition,
                holder_surface: None,
                ..
            } = api
            else {
                continue;
            };
            if !self.instantiable_concrete_types.contains(&name.name) {
                continue;
            }
            let Some(template) = instantiated_template(rs_definition.as_deref(), cpp_definition)
            else {
                continue;
            };
            let members = self
                .template_member_functions
                .get(&template)
                .map(Vec::as_slice)
                .unwrap_or_default();
            // The bindgen-style name each member is filed under. bindgen
            // numbers an overload set when it emits one and emitted none of
            // these, so every member of an overload set arrives under the one
            // name; this name only has to be an identifier and to be unique,
            // since the Rust name comes from the C++ name and the overload
            // tracker numbers that.
            let items = Scope::Items(name.name.get_namespace().clone());
            let idents = instantiation_bases::instantiation_member_idents(
                &name.name,
                members,
                |candidate| self.names.is_given(&items, candidate),
            );
            self.instantiation_member_idents
                .insert(name.name.clone(), idents.clone());
            // The name each member wants in Rust before the overload tracker
            // numbers it, worked out as it is for a method which is analyzed:
            // a refused member never reaches the analysis, and the note
            // standing in for it is a method of the instantiation which has to
            // be named as the method would have been.
            let TemplateMemberRustNames {
                names: rust_names,
                withheld,
            } = template_member_rust_names(members, &idents);
            for (index, (member, ident)) in members.iter().zip(idents).enumerate() {
                let (Some(ident), Some(rust_name)) = (ident, rust_names[index].clone()) else {
                    continue;
                };
                let ident = make_ident(ident);
                let cpp_name = CppOriginalName::from_template_member_function_name(&member.name);
                let api_name = ApiName::new_with_cpp_name(
                    name.name.get_namespace(),
                    ident.clone(),
                    Some(cpp_name.clone()),
                );
                if member.operator.is_some() {
                    operator_names.push((api_name.name.clone(), rust_name.clone()));
                }
                if withheld.contains(&index) {
                    withheld_operators.push(api_name.name.clone());
                }
                give_member_item(self.names, &api_name);
                members_to_add.push(
                    match template_member_function(&name.name, &name.name, member, ident, &cpp_name)
                    {
                        Ok(fun) => Member::Bind(api_name, fun, name.name.clone(), rust_name),
                        Err(err) => Member::Refuse(api_name, name.name.clone(), rust_name, err),
                    },
                );
            }
            // Each friend operator, bound as a non-member operator of an
            // ordinary class is: the instantiation, which bindgen's marker
            // stands for, is the operand whose method it becomes.
            let instantiation = HashSet::from([name.name.clone()]);
            let friends = self
                .parse_callback_results
                .template_friend_operators(&template);
            for (index, friend) in friends.iter().enumerate() {
                let Some(TemplateMemberOperator::Overloaded(operator)) = friend.operator else {
                    continue;
                };
                let stem = overloaded_operator_rust_name(operator);
                let ident = make_ident(format!("{stem}_friend{index}"));
                let cpp_name = CppOriginalName::from_template_member_function_name(&friend.name);
                let api_name = ApiName::new_with_cpp_name(
                    name.name.get_namespace(),
                    ident.clone(),
                    Some(cpp_name.clone()),
                );
                let fun = match template_member_function(
                    &name.name, &name.name, friend, ident, &cpp_name,
                ) {
                    // No member, as a non-member operator of a class is not.
                    Ok(mut fun) => {
                        fun.facts.method_kind = None;
                        fun
                    }
                    Err(err) => {
                        give_member_item(self.names, &api_name);
                        members_to_add.push(Member::Refuse(
                            api_name,
                            name.name.clone(),
                            stem.to_string(),
                            err,
                        ));
                        continue;
                    }
                };
                // Found by argument-dependent lookup alone, and declared by the
                // class one of its operands is.
                let lookup = overloaded_operators::OperatorLookup {
                    nameable: false,
                    contested: false,
                    declared_in_operand_class: true,
                    is_consteval: friend.is_consteval,
                    friend_of_instantiation: true,
                };
                let (api_name, fun) = overloaded_operators::attach(
                    api_name,
                    fun,
                    operator,
                    &instantiation,
                    &HashSet::new(),
                    self.names,
                    Some(lookup),
                );
                if matches!(fun.synthetic_cpp, Some((_, CppFunctionKind::Function))) {
                    members_to_add.push(Member::Refuse(
                        api_name,
                        name.name.clone(),
                        stem.to_string(),
                        ConvertErrorFromCpp::OperatorWithheld {
                            operator: overloaded_operator_cpp_name(operator).to_string(),
                            reason: OperatorWithheld::NoBoundOperand,
                        },
                    ));
                    continue;
                }
                let rust_name = operator_rust_stem(&fun).unwrap_or(stem).to_string();
                operator_names.push((api_name.name.clone(), rust_name.clone()));
                members_to_add.push(Member::Bind(api_name, fun, name.name.clone(), rust_name));
            }
        }

        self.operator_rust_names.extend(operator_names);
        self.withheld_operators.extend(withheld_operators);

        // Every name these members will want, before any of them is numbered.
        // `reserve_ideal_names` ran over the APIs bindgen produced and none of
        // these were among them; without this the overload tracker hands a
        // numbered name to one member which another member declares for
        // itself, and the numbered one wins - so a call to `get1` would reach
        // an overload of `get` rather than the `get1` C++ declares.
        // Each is noted for the keyword rule too, so that a member C++ spells
        // `type_` keeps the name beside the escape of a member `type`.
        for member in &members_to_add {
            let (name, self_ty, rust_name) = match member {
                Member::Bind(name, _, self_ty, rust_name)
                | Member::Refuse(name, self_ty, rust_name, _) => (name, self_ty, rust_name),
            };
            self.reserve_on(self_ty, rust_name);
            self.overloads.note_member(
                &Scope::members_of(self_ty),
                rust_name,
                NotedMember {
                    was_named_by_bindgen: false,
                    is_keyword_escape: name
                        .cpp_name_if_present()
                        .is_some_and(|cpp| validate_ident_ok_for_rust(cpp).is_err()),
                    arity: 0,
                    keyword_rule_only: true,
                },
            );
        }

        let mut results = apis;
        for member in members_to_add {
            match member {
                Member::Bind(name, fun, _, _) => {
                    self.analyze_and_add(
                        &name,
                        fun,
                        &mut results,
                        TypeConversionSophistication::Regular,
                        None,
                    );
                }
                // Numbered by the same overload tracker as the members which
                // were bound, in the same pass over the declarations, because
                // a refused member is one of the overload set: without that
                // the note for a refused `get` and the binding for a `get`
                // beside it are two `fn get` in one `impl` block. That is what
                // `analyze_foreign_fn` does for a method it refuses on an
                // ordinary class, and the numbering has to agree with it.
                //
                // The API itself is filed under the name the member was going
                // to get, as an ignored function is, because the
                // instantiation's own name is taken. The context is what puts
                // the note in the instantiation's `impl` block, and what keeps
                // it through garbage collection - see
                // `filter_apis_by_following_edges_from_allowlist`.
                Member::Refuse(name, self_ty, rust_name, err) => {
                    // A refused member is still a declaration of its name, so
                    // it counts toward the positions the bound members report.
                    let cpp_declared_name = name
                        .cpp_name_if_present()
                        .map(|n| n.for_validation().to_string());
                    let (rust_name, _) = self.get_overload_name(
                        self_ty.get_namespace(),
                        self_ty.get_final_item(),
                        rust_name,
                        cpp_declared_name.as_deref(),
                    );
                    let ctx = self.error_context_for_method(&self_ty, &rust_name);
                    results.push(Api::IgnoredItem {
                        name,
                        err,
                        note: Note::Stub(ctx),
                    });
                }
            }
        }
        results
    }

    /// Leave a note in place of each member function template a class declares,
    /// none of which autocxx binds.
    ///
    /// The note is a method of the class like any other, so it takes its Rust
    /// name from the same calculation and its number from the same overload
    /// tracker as the methods which were bound: otherwise a note for a template
    /// `both` and the binding for the `both(int)` beside it are two `fn both`
    /// in one `impl` block. Runs after every method which is analyzed and after
    /// the instantiation members, so those names are taken before these ask.
    ///
    /// For an instantiation the members are the class template's, on the terms
    /// `add_template_instantiation_members` reads them: from the primary
    /// template, and only under `instantiable!`. A constructor template is left
    /// alone, as a class template's declared constructors are - a note named
    /// `new` would collide with the constructor autocxx generates.
    fn add_member_function_template_notes(
        &mut self,
        apis: ApiVec<FnPrePhase1>,
    ) -> ApiVec<FnPrePhase1> {
        if self.member_function_templates.is_empty() {
            return apis;
        }
        // The class the note hangs off, and the class whose declaration the
        // member was read from, which differ for an instantiation.
        let mut owners: Vec<(QualifiedName, QualifiedName)> = Vec::new();
        for api in apis.iter() {
            match api {
                // A class template's own `impl` block is never generated -
                // autocxx cannot `impl A` where C++ wrote `A<T>` - so a note
                // put there would have nowhere to go. Its members are reached
                // through the instantiations below.
                Api::Struct { name, .. } if !self.is_generic_type(&name.name) => {
                    owners.push((name.name.clone(), name.name.clone()));
                }
                Api::ConcreteType {
                    name,
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } if self.instantiable_concrete_types.contains(&name.name) => {
                    if let Some(template) =
                        instantiated_template(rs_definition.as_deref(), cpp_definition)
                    {
                        owners.push((name.name.clone(), template));
                    }
                }
                _ => {}
            }
        }

        // Every name already spoken for, the types analysis manufactured
        // included: those are merged in after these notes, so a note which took
        // one would collide with it. `ApiVec::push` replaces a pair of
        // same-named APIs with one error, so a collision costs both the note
        // and whatever it landed on.
        self.note_items(&apis);
        let mut notes = Vec::new();
        for (self_ty, declarer) in owners {
            let Some(members) = self.member_function_templates.get(&declarer) else {
                continue;
            };
            for member in members {
                if !matches!(member.visibility, CppVisibility::Public) {
                    continue;
                }
                if matches!(member.kind, CppMethodKind::Constructor) {
                    continue;
                }
                let cpp_name = CppOriginalName::from_member_function_template_name(&member.name);
                // An operator template has no name here: what to call an
                // operator in Rust is `--represent-cxx-operators`' question,
                // decided on a path a member function template never reaches.
                let Some(rust_name) = note_rust_name(&cpp_name) else {
                    continue;
                };
                let stem =
                    generated_names::member_item(self_ty.get_final_item(), &member.name.clone());
                // The field, not a method of `self`: `members` borrows another.
                let item = self.names.allocate_item(
                    self_ty.get_namespace(),
                    &stem,
                    Entry::generated(Kind::Note, Phase::Functions),
                );
                let api_name =
                    ApiName::new_from_qualified_name_and_cpp_name(item, Some(cpp_name.clone()));
                notes.push((
                    api_name,
                    self_ty.clone(),
                    rust_name,
                    // Which of the two notes it gets: an instantiation's
                    // members were read from its class template, and only that
                    // was read.
                    self_ty != declarer,
                    member.template_parameters,
                ));
            }
        }

        let mut results = apis;
        for (name, self_ty, rust_name, from_class_template, template_parameters) in notes {
            // A member function template is a declaration of its name too,
            // though it runs after every method which is analyzed, so no
            // bound method's position counts it.
            let cpp_declared_name = name
                .cpp_name_if_present()
                .map(|n| n.for_validation().to_string());
            let (rust_name, _) = self.get_overload_name(
                self_ty.get_namespace(),
                self_ty.get_final_item(),
                rust_name,
                cpp_declared_name.as_deref(),
            );
            let ctx = self.error_context_for_method(&self_ty, &rust_name);
            results.push(Api::IgnoredItem {
                name,
                err: if from_class_template {
                    ConvertErrorFromCpp::MemberFunctionTemplateOfClassTemplate(template_parameters)
                } else {
                    ConvertErrorFromCpp::MemberFunctionTemplate(template_parameters)
                },
                note: Note::Stub(ctx),
            });
        }
        results
    }

    /// Leave a note in place of each conversion operator and call operator a
    /// class declares which bindgen generated no method for: autocxx binds
    /// neither. One which arrived as a method is bound as that method, or the
    /// method's own refusal says why not.
    ///
    /// The notes above are named from C++ and these are not: `operator long
    /// long` and `operator()` are no identifiers, so the name is invented here
    /// and the overload tracker numbers it, exactly as it numbers a class's
    /// second `get`. Two such conversion operators on one class therefore read
    /// as `conversion_operator` and `conversion_operator1`, with the target
    /// type each one converts to in its own message.
    ///
    /// Only an ordinary class gets these, and an enumeration a namespace-scope
    /// operator template takes, besides an `instantiable!` instantiation's
    /// notes for its class template's friend operators. A class template's
    /// `impl` block is
    /// never generated, and an instantiation is not offered them either:
    /// bindgen spells a conversion operator's target type from the class
    /// template's declaration, so `operator T` for an instantiation would name
    /// a type which exists nowhere.
    ///
    /// Also notes each method and namespace-scope function bindgen generated
    /// nothing for because of its calling convention, under the name a bound
    /// one would have.
    ///
    /// Runs beside the notes above, after every pass which gives a class a
    /// member, so those names are taken before these ask.
    fn add_operator_notes(&mut self, apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase1> {
        // Each `instantiable!` instantiation, with the class template whose
        // friend operators it takes notes for.
        let instantiations: Vec<(QualifiedName, QualifiedName)> = apis
            .iter()
            .filter_map(|api| match api {
                Api::ConcreteType {
                    name,
                    rs_definition,
                    cpp_definition,
                    holder_surface: None,
                    ..
                } if self.instantiable_concrete_types.contains(&name.name) => Some((
                    name.name.clone(),
                    instantiated_template(rs_definition.as_deref(), cpp_definition)?,
                )),
                _ => None,
            })
            .collect();
        if self.operators.is_empty() && instantiations.is_empty() {
            return apis;
        }
        let owners: Vec<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct { name, .. } if !self.is_generic_type(&name.name) => {
                    Some(name.name.clone())
                }
                Api::Enum { name, .. } => Some(name.name.clone()),
                _ => None,
            })
            .collect();

        // Every name already spoken for, for the reason
        // `add_member_function_template_notes` gathers the same set: a note
        // which took one costs both itself and whatever it landed on.
        self.note_items(&apis);
        // The conversion functions which arrived as methods.
        let methods: HashSet<(&QualifiedName, &str)> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Function {
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::Method { impl_for, .. },
                            ..
                        },
                    ..
                } => Some((impl_for, fun.facts.conversion_target()?.written.as_str())),
                _ => None,
            })
            .collect();
        // How many call operators of each class arrived as methods. Nothing
        // tells one call operator's report from another's method but the
        // order, so the count stands for the first ones bindgen generated.
        let mut call_methods: HashMap<&QualifiedName, usize> = HashMap::new();
        for api in apis.iter() {
            if let Api::Function {
                fun,
                analysis:
                    FnAnalysis {
                        kind: FnKind::Method { impl_for, .. },
                        ..
                    },
                ..
            } = api
            {
                if fun.facts.is_call_operator() {
                    *call_methods.entry(impl_for).or_default() += 1;
                }
            }
        }
        let mut notes = Vec::new();
        for self_ty in owners {
            let Some(ReportedOperators {
                conversions,
                calls,
                ungenerated_comparisons,
                ungenerated_overloaded,
            }) = self.operators.get(&self_ty)
            else {
                continue;
            };
            // A private operator gets no note, for the reason a private
            // anything gets none: nothing generated outside the class may name
            // it, so there is nothing the reader could do about it.
            for conversion in conversions.iter().filter(|conversion| {
                matches!(conversion.visibility, CppVisibility::Public)
                    && !(conversion.generated
                        && methods.contains(&(&self_ty, conversion.target_type.as_str())))
            }) {
                notes.push((
                    self_ty.clone(),
                    "conversion_operator",
                    ConvertErrorFromCpp::ConversionOperator(conversion.target_type.clone()),
                ));
            }
            let mut bound = call_methods.get(&self_ty).copied().unwrap_or_default();
            for call in calls {
                if call.generated && bound > 0 {
                    bound -= 1;
                    continue;
                }
                if matches!(call.visibility, CppVisibility::Public) {
                    notes.push((
                        self_ty.clone(),
                        "call_operator",
                        ConvertErrorFromCpp::CallOperator(call.parameters),
                    ));
                }
            }
            for (operator, _) in ungenerated_comparisons
                .iter()
                .filter(|(_, visibility)| matches!(visibility, CppVisibility::Public))
            {
                notes.push(match operator {
                    ComparisonOperator::ThreeWay => (
                        self_ty.clone(),
                        THREE_WAY_COMPARISON_RUST_NAME,
                        ConvertErrorFromCpp::ThreeWayComparisonOperator,
                    ),
                    _ => (
                        self_ty.clone(),
                        "comparison_operator",
                        ConvertErrorFromCpp::ComparisonOperator(
                            comparison_operator_cpp_name(*operator).to_string(),
                        ),
                    ),
                });
            }
            for operator in ungenerated_overloaded
                .iter()
                .filter(|operator| matches!(operator.visibility, CppVisibility::Public))
            {
                notes.push((
                    self_ty.clone(),
                    overloaded_operator_rust_name(operator.operator),
                    ConvertErrorFromCpp::OperatorRefused {
                        operator: overloaded_operator_cpp_name(operator.operator).to_string(),
                        reason: match operator.reason {
                            UngeneratedOperatorReason::Declined => OperatorRefusal::Declined,
                            UngeneratedOperatorReason::Template
                            | UngeneratedOperatorReason::ClassTemplateMember => {
                                OperatorRefusal::Template
                            }
                            UngeneratedOperatorReason::ClassTemplateFriend => {
                                OperatorRefusal::FriendOfClassTemplate
                            }
                        },
                    },
                ));
            }
        }
        for (self_ty, template) in instantiations {
            for operator in self
                .parse_callback_results
                .ungenerated_overloaded_operators(&template)
                .iter()
                .filter(|operator| {
                    operator.reason == UngeneratedOperatorReason::ClassTemplateFriend
                })
            {
                notes.push((
                    self_ty.clone(),
                    overloaded_operator_rust_name(operator.operator),
                    ConvertErrorFromCpp::OperatorRefused {
                        operator: overloaded_operator_cpp_name(operator.operator).to_string(),
                        reason: OperatorRefusal::FriendOfClassTemplate,
                    },
                ));
            }
        }

        let mut results = apis;
        for (self_ty, stem_name, err) in notes {
            let stem = generated_names::member_item(self_ty.get_final_item(), stem_name);
            let name = ApiName::new_from_qualified_name(
                self.allocate_note_item(self_ty.get_namespace(), &stem),
            );
            // A synthesized note ident, not a C++ declaration: no key, so it
            // cannot shift a real declaration's ordinal.
            let (rust_name, _) = self.get_overload_name(
                self_ty.get_namespace(),
                self_ty.get_final_item(),
                stem_name.to_string(),
                None,
            );
            let ctx = self.error_context_for_method(&self_ty, &rust_name);
            results.push(Api::IgnoredItem {
                name,
                err,
                note: Note::Stub(ctx),
            });
        }
        results
    }

    /// Adds an API, usually a synthesized API. Returns the final calculated API name, which can be used
    /// for others to depend on this.
    fn analyze_and_add<P: AnalysisPhase<FunAnalysis = FnAnalysis>>(
        &mut self,
        name: &ApiName,
        new_func: Box<FuncToConvert>,
        results: &mut ApiVec<P>,
        sophistication: TypeConversionSophistication,
        predetermined_rust_name: Option<String>,
    ) -> QualifiedName {
        let (analysis, name) =
            self.analyze_foreign_fn(name, &new_func, sophistication, predetermined_rust_name);
        results.push(Api::Function {
            fun: new_func,
            analysis,
            name: name.clone(),
        });
        name.name
    }

    /// Determine how to materialize a function.
    ///
    /// The main job here is to determine whether a function can simply be noted
    /// in the [`cxx::bridge`] mod and passed directly to cxx, or if it needs a Rust-side
    /// wrapper function, or if it needs a C++-side wrapper function, or both.
    /// We aim for the simplest case but, for example:
    /// * We'll need a C++ wrapper for static methods
    /// * We'll need a C++ wrapper for parameters which need to be wrapped and unwrapped
    ///   to [`cxx::UniquePtr`]
    /// * We'll need a Rust wrapper if we've got a C++ wrapper and it's a method.
    /// * We may need wrappers if names conflict.
    /// * etc.
    ///
    /// The other major thing we do here is figure out naming for the function.
    /// This depends on overloads, and what other functions are floating around.
    /// The output of this analysis phase is used by both Rust and C++ codegen.
    fn analyze_foreign_fn(
        &mut self,
        name: &ApiName,
        fun: &FuncToConvert,
        sophistication: TypeConversionSophistication,
        predetermined_rust_name: Option<String>,
    ) -> (FnAnalysis, ApiName) {
        let cpp_original_name = name.cpp_name_if_present();
        let ns = name.name.get_namespace();

        // Let's gather some pre-wisdom about the name of the function.
        // We're shortly going to plunge into analyzing the parameters,
        // and it would be nice to have some idea of the function name
        // for diagnostics whilst we do that.
        let initial_rust_name = fun.ident.to_string();
        let diagnostic_name = cpp_original_name
            .as_ref()
            .map_or(&initial_rust_name, |n| n.diagnostic_display_name());
        let diagnostic_name = QualifiedName::new(ns, make_ident(diagnostic_name));
        // The names a directive naming this member on its class designates it
        // by: its C++ name, which for a conversion or call operator is not the
        // one bindgen reported.
        let directive_members: Vec<String> =
            match (fun.facts.conversion_target(), fun.facts.operator()) {
                (Some(target), _) => conversion_names::conversion_function_names(target),
                (None, _) if fun.facts.is_call_operator() => vec![CALL_OPERATOR.to_string()],
                (None, Some(operator)) => vec![operator.cpp_name().to_string()],
                (None, None)
                    if matches!(
                        fun.synthetic_cpp,
                        Some((CppFunctionBody::Assignment { .. }, _))
                    ) =>
                {
                    vec![ASSIGNMENT_OPERATOR.to_string()]
                }
                (None, None) => vec![diagnostic_name.get_final_item().to_string()],
            };

        // Now let's analyze all the parameters.
        // See if any have annotations which our fork of bindgen has craftily inserted...
        self.specialization_by_value = None;
        self.specialization_by_rvalue_reference = None;
        self.accessed_variable = match &fun.synthetic_cpp {
            Some((
                CppFunctionBody::VariableRead { name, .. }
                | CppFunctionBody::VariableWrite(name)
                | CppFunctionBody::VariableAddress(name),
                _,
            )) => Some(name.clone()),
            _ => None,
        };
        let is_comparison = fun
            .facts
            .operator()
            .and_then(CppOperator::comparison)
            .is_some();
        self.refuses_volatile_object_rvalue = !matches!(
            fun.facts.special_member,
            Some(SpecialMemberKind::MoveConstructor)
        );
        let (param_details, bads): (Vec<_>, Vec<_>) = fun
            .inputs
            .iter()
            .enumerate()
            .map(|(index, i)| {
                self.convert_fn_arg(
                    i,
                    ns,
                    &diagnostic_name,
                    fun.synthesized_this_type.as_ref(),
                    true,
                    false,
                    None,
                    sophistication,
                    false,
                    fun.function_type_params.get(index).and_then(Option::as_ref),
                )
                .and_then(|converted| {
                    if is_comparison {
                        self.copied_comparison_operand(
                            i,
                            ns,
                            &diagnostic_name,
                            sophistication,
                            converted,
                        )
                    } else {
                        Ok(converted)
                    }
                })
                .map_err(|err| ConvertErrorFromCpp::Argument {
                    arg: describe_arg(i),
                    err: Box::new(err),
                })
            })
            .partition(Result::is_ok);
        self.refuses_volatile_object_rvalue = false;
        let (mut params, mut param_details): (Punctuated<_, Comma>, Vec<_>) =
            param_details.into_iter().map(Result::unwrap).unzip();
        disambiguate_parameter_names(self.names, &name.name, &mut params, &mut param_details);

        let params_deps: HashSet<_> = param_details
            .iter()
            .flat_map(|p| p.deps.iter().cloned())
            .collect();
        let self_ty = param_details
            .iter()
            .find_map(|pd| pd.self_type.as_ref())
            .cloned();

        // End of parameter processing.
        // Work out naming, part one.
        let ideal_rust_name = self.ideal_rust_name_of(name, fun);

        // The name C++ declares this function under, keying the count of which
        // declaration of that name this is. Falls back to the ideal Rust name,
        // which is the C++ name wherever bindgen recorded no other. `None` for
        // a function autocxx synthesized: that is no declaration and must not
        // shift the count of one.
        //
        // A member autocxx made from a template's which C++ names after a Rust
        // keyword is a declaration of that name all the same: the keyword rule
        // has to tell its escape from a member C++ spells that way.
        let cpp_declared_name: Option<String> = match fun.provenance {
            Provenance::Bindgen => Some(
                match (fun.facts.conversion_target(), fun.facts.operator()) {
                    // bindgen names every conversion function alike.
                    (Some(target), _) => format!("operator {}", target.written),
                    (None, _) if fun.facts.is_call_operator() => CALL_OPERATOR.to_string(),
                    (None, Some(operator)) => operator.cpp_name().to_string(),
                    (None, None) => cpp_original_name.map_or_else(
                        || ideal_rust_name.clone(),
                        |n| n.for_validation().to_string(),
                    ),
                },
            ),
            _ => cpp_original_name
                .filter(|n| validate_ident_ok_for_rust(n).is_err())
                .map(|n| n.for_validation().to_string()),
        };

        // Let's spend some time figuring out the kind of this function (i.e. method,
        // virtual function, etc.)
        // Part one, work out if this is a static method.
        let (is_static_method, self_ty, receiver_mutability) = match self_ty {
            None => {
                // Even if we can't find a 'self' parameter this could conceivably
                // be a static method.
                let self_ty = fun.self_ty.clone();
                (self_ty.is_some(), self_ty, None)
            }
            Some((self_ty, receiver_mutability)) => {
                (false, Some(self_ty), Some(receiver_mutability))
            }
        };

        // Part two, work out if this is a function, or method, or whatever.
        // First determine if this is actually a trait implementation.
        let trait_details = self.trait_creation_details_for_synthetic_function(
            fun.add_to_trait.as_ref(),
            ns,
            &ideal_rust_name,
            self_ty.as_ref(),
        );
        // `Some` only where the overload tracker had to number this function,
        // and then the count of declarations of the same C++ name in the same
        // scope which came first - i.e. which C++ declaration this is. Keyed
        // by the C++ name, not the requested Rust name, which a keyword rename
        // can land on another function's genuine name. It stays `None` for a
        // name autocxx predetermined and for the synthesized casts and
        // allocators below, none of which has a C++ declaration behind it. It
        // exists to be documented; see `rename_doc`.
        let mut overload_index = None;
        let (kind, error_context, rust_name) = if let Some(trait_details) = trait_details {
            trait_details
        } else if let Some(self_ty) = self_ty {
            // Some kind of method or static method.
            let type_ident = self_ty.get_final_item();
            // bindgen generates methods with the name:
            // {class}_{method name}
            // It then generates an impl section for the Rust type
            // with the original name, but we currently discard that impl section.
            // We want to feed cxx methods with just the method name, so let's
            // strip off the class name.
            let mut rust_name = ideal_rust_name;
            let nested_type_ident = self
                .nested_type_name_map
                .get(&self_ty)
                .map_or_else(|| self_ty.get_final_item(), |s| s.as_str());
            if matches!(
                fun.facts.special_member,
                Some(SpecialMemberKind::CopyConstructor | SpecialMemberKind::MoveConstructor)
            ) {
                let is_move = matches!(
                    fun.facts.special_member,
                    Some(SpecialMemberKind::MoveConstructor)
                );
                if let Some(constructor_suffix) = rust_name.strip_prefix(nested_type_ident) {
                    rust_name = format!("new{constructor_suffix}");
                }
                rust_name = predetermined_rust_name.unwrap_or_else(|| {
                    let (name, index) = self.get_overload_name(
                        ns,
                        type_ident,
                        rust_name,
                        cpp_declared_name.as_deref(),
                    );
                    overload_index = index;
                    name
                });
                let error_context = self.error_context_for_method(&self_ty, &rust_name);

                // A copy constructor taking a non-const source - `T(T&)` or
                // `T(volatile T&)` - cannot implement CopyNew, which copies from
                // a `&self`, so we treat it as a regular constructor. The
                // const-qualified forms, `T(const T&)` and `T(const volatile
                // T&)`, both can and do implement CopyNew.
                //
                // Ask what C++ wrote, rather than what the parameter has been
                // translated to: under `ReferencesWrappedAllFunctionsSafe`
                // every C++ reference becomes a pointer, so a source spelled
                // `const T&` would answer "not a reference" and every copy
                // constructor in that mode would quietly become an ordinary
                // one. If this is `None`, then something weird is going on;
                // we'll check for that later when we have enough context to
                // generate useful errors.
                let arg_is_const_reference = param_details
                    .get(1)
                    .is_some_and(|param| param.has_lifetime && !param.is_mutable_reference);
                if is_move || arg_is_const_reference {
                    let (kind, method_name, trait_id) = if is_move {
                        (
                            TraitMethodKind::MoveConstructor,
                            "move_new",
                            quote! { MoveNew },
                        )
                    } else {
                        (
                            TraitMethodKind::CopyConstructor,
                            "copy_new",
                            quote! { CopyNew },
                        )
                    };
                    let ty = Type::Path(self_ty.to_type_path());
                    (
                        FnKind::TraitMethod {
                            kind,
                            impl_for: self_ty,
                            details: Box::new(TraitMethodDetails {
                                trt: TraitImplSignature {
                                    ty: ty.into(),
                                    trait_signature: parse_quote! {
                                        autocxx::moveit::new:: #trait_id
                                    },
                                    unsafety: Some(parse_quote! { unsafe }),
                                },
                                avoid_self: true,
                                method_name: make_ident(method_name),
                                parameter_reordering: Some(vec![1, 0]),
                            }),
                        },
                        error_context,
                        rust_name,
                    )
                } else {
                    (
                        FnKind::Method {
                            impl_for: self_ty,
                            method_kind: MethodKind::Constructor { is_default: false },
                        },
                        error_context,
                        rust_name,
                    )
                }
            } else if matches!(
                fun.facts.special_member,
                Some(SpecialMemberKind::Destructor)
            ) {
                // bindgen names a destructor `<class>_destructor`, which holds
                // a `__` cxx refuses after a class ending in `_`.
                if let Some(class) = rust_name.strip_suffix("_destructor") {
                    rust_name =
                        generated_names::join_without_double_underscores([class, "destructor"]);
                }
                rust_name = predetermined_rust_name.unwrap_or_else(|| {
                    let (name, index) = self.get_overload_name(
                        ns,
                        type_ident,
                        rust_name,
                        cpp_declared_name.as_deref(),
                    );
                    overload_index = index;
                    name
                });
                let error_context = self.error_context_for_method(&self_ty, &rust_name);
                let ty = Type::Path(self_ty.to_type_path());
                (
                    FnKind::TraitMethod {
                        kind: TraitMethodKind::Destructor,
                        impl_for: self_ty,
                        details: Box::new(TraitMethodDetails {
                            trt: TraitImplSignature {
                                ty: ty.into(),
                                trait_signature: parse_quote! {
                                    ::core::ops::Drop
                                },
                                unsafety: None,
                            },
                            avoid_self: false,
                            method_name: make_ident("drop"),
                            parameter_reordering: None,
                        }),
                    },
                    error_context,
                    rust_name,
                )
            } else {
                let method_kind = if let Some(constructor_suffix) =
                    constructor_with_suffix(&rust_name, nested_type_ident, fun.facts.method_kind)
                {
                    // It's a constructor. bindgen generates
                    // fn Type(this: *mut Type, ...args)
                    // We want
                    // fn new(this: *mut Type, ...args)
                    // Later code will spot this and re-enter us, and we'll make
                    // a duplicate function in the above 'if' clause like this:
                    // fn make_unique(...args) -> Type
                    // which later code will convert to
                    // fn make_unique(...args) -> UniquePtr<Type>
                    // A type's several constructors all arrive under the type's
                    // own name, so the suffix is empty and `get_overload_name`
                    // below numbers them as it numbers every other overload.
                    rust_name = format!("new{constructor_suffix}");
                    MethodKind::Constructor {
                        is_default: matches!(
                            fun.facts.special_member,
                            Some(SpecialMemberKind::DefaultConstructor)
                        ),
                    }
                } else if is_static_method {
                    MethodKind::Static
                } else {
                    let receiver_mutability =
                        receiver_mutability.expect("Failed to find receiver details");
                    match fun.facts.virtualness {
                        None => MethodKind::Normal,
                        Some(Virtualness::Virtual) => MethodKind::Virtual(receiver_mutability),
                        Some(Virtualness::PureVirtual) => {
                            MethodKind::PureVirtual(receiver_mutability)
                        }
                    }
                };
                // Disambiguate overloads.
                let rust_name = predetermined_rust_name.unwrap_or_else(|| {
                    let (name, index) = self.get_overload_name(
                        ns,
                        type_ident,
                        rust_name,
                        cpp_declared_name.as_deref(),
                    );
                    overload_index = index;
                    name
                });
                let error_context = self.error_context_for_method(&self_ty, &rust_name);
                (
                    FnKind::Method {
                        impl_for: self_ty,
                        method_kind,
                    },
                    error_context,
                    rust_name,
                )
            }
        } else {
            // Not a method.
            // What shall we call this function? It may be overloaded.
            let (rust_name, index) = match predetermined_rust_name {
                Some(rust_name) => (rust_name, None),
                None => self.get_function_overload_name(
                    ns,
                    ideal_rust_name,
                    cpp_declared_name.as_deref(),
                ),
            };
            overload_index = index;
            (
                FnKind::Function,
                ErrorContext::new_for_item(make_ident(&rust_name)),
                rust_name,
            )
        };

        // A call operator is documented under its C++ name, which bindgen
        // reported in the form of the identifier it generated.
        let operator_name = if fun.facts.is_call_operator() {
            Some(CppOriginalName::of_call_operator())
        } else {
            fun.facts.operator().map(CppOriginalName::of_operator)
        };
        let documented_name = operator_name.as_ref().or(cpp_original_name);
        // The declaration this is, where C++ declares others of its name in
        // the same scope; see `rename_doc`.
        let overload = cpp_original_name
            .map(CppOriginalName::for_validation)
            .filter(|_| {
                self.bindgen_declarations
                    .get(&(
                        signature_check::declaration_scope(name, fun),
                        signature_check::member_key(name, fun),
                    ))
                    .is_some_and(|count| *count > 1)
            })
            .and_then(|_| {
                cpp_signature(
                    documented_name.map(CppOriginalName::for_validation)?,
                    &param_details,
                    receiver_mutability,
                    fun.facts.object.ref_qualifier,
                )
            });
        // A member of a set a using-declaration brings in, called by name.
        let by_name_overload_of = self.using_declared_overloads.get(&name.name);
        let rename_doc = match (
            fun.facts.conversion_target(),
            &fun.synthetic_cpp,
            by_name_overload_of,
        ) {
            (Some(target), _, _) => conversion_doc(&target.written, receiver_mutability, fun),
            (
                None,
                Some((
                    CppFunctionBody::InheritedOverloadCall {
                        base_cpp_spelling, ..
                    },
                    _,
                )),
                _,
            )
            | (None, _, Some(base_cpp_spelling)) => inherited_overload_doc(
                documented_name,
                &param_details,
                receiver_mutability,
                fun.facts.object.ref_qualifier,
                base_cpp_spelling.as_str(),
            ),
            (None, _, None) => {
                let scope = match &kind {
                    FnKind::Method { impl_for, .. } => Some(Scope::Members(
                        ns.clone(),
                        impl_for.get_final_item().to_string(),
                    )),
                    FnKind::Function => Some(Scope::Values(ns.clone())),
                    FnKind::TraitMethod { .. } => None,
                };
                let index_note = scope
                    .and_then(|scope| self.names.entry(&scope, &rust_name))
                    .and_then(Entry::rename_note);
                rename_doc(
                    &rust_name,
                    documented_name,
                    &fun.provenance,
                    &kind,
                    overload_index,
                    overload.as_deref(),
                    index_note,
                )
            }
        };

        // Whether this is C++'s `operator=`, which three of the ignore
        // reasons below turn on. Nothing reaches them: the parse phase hands
        // every `operator=` to its class's `StructDetails` for the special
        // member analysis, and makes no function of it, since a function
        // named for it would meet a member's name and every pass which acts
        // on functions.
        let is_assignment_operator = matches!(
            fun.facts.special_member,
            Some(SpecialMemberKind::AssignmentOperator)
        );

        // If we encounter errors from here on, we can give some context around
        // where the error occurred such that we can put a marker in the output
        // Rust code to indicate that a problem occurred (benefiting people using
        // rust-analyzer or similar). Make a closure to make this easy.
        let mut ignore_reason = Ok(());
        let mut set_ignore_reason =
            |err| ignore_reason = Err(ConvertErrorWithContext(err, Some(error_context.clone())));

        // Now we have figured out the type of function (from its parameters)
        // we might have determined that we have a constructor. If so,
        // annoyingly, we need to go back and fiddle with the parameters in a
        // different way. This is because we want the first parameter to be a
        // pointer not a reference. For copy + move constructors, we also
        // enforce Rust-side conversions to comply with moveit traits.
        match kind {
            FnKind::Method {
                method_kind: MethodKind::Constructor { .. },
                ..
            } => {
                self.reanalyze_parameter(
                    0,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    None,
                    sophistication,
                    true,
                    false,
                )
                .unwrap_or_else(&mut set_ignore_reason);
            }

            FnKind::TraitMethod {
                kind: TraitMethodKind::Destructor,
                ..
            } => {
                self.reanalyze_parameter(
                    0,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    Some(ForcedRustConversion::Pointer(
                        PointerRustConversion::FromTypeToPtr,
                    )),
                    sophistication,
                    false,
                    false,
                )
                .unwrap_or_else(&mut set_ignore_reason);
            }
            FnKind::TraitMethod {
                kind: TraitMethodKind::CopyConstructor,
                ..
            } => {
                if param_details.len() < 2 {
                    set_ignore_reason(ConvertErrorFromCpp::ConstructorWithOnlyOneParam);
                }
                if param_details.len() > 2 {
                    set_ignore_reason(ConvertErrorFromCpp::ConstructorWithMultipleParams);
                }
                self.reanalyze_parameter(
                    0,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    Some(ForcedRustConversion::Pointer(
                        PointerRustConversion::FromPinMaybeUninitToPtr,
                    )),
                    sophistication,
                    false,
                    false,
                )
                .unwrap_or_else(&mut set_ignore_reason);
                // `CopyNew::copy_new` copies from a `&Self`, so the source has
                // to arrive as a Rust reference whatever the unsafety policy
                // says about C++ references in general. Naming a conversion
                // for it - even the identity one - is how this asks
                // `argument_conversion_details` not to wrap it, which is what
                // `ReferencesWrappedAllFunctionsSafe` would otherwise do. Every
                // other policy leaves it as a `&T` anyway, so this changes
                // nothing there.
                self.reanalyze_parameter(
                    1,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    Some(ForcedRustConversion::Identity),
                    sophistication,
                    false,
                    false,
                )
                .unwrap_or_else(&mut set_ignore_reason);
            }

            FnKind::TraitMethod {
                kind: TraitMethodKind::MoveConstructor,
                ..
            } => {
                if param_details.len() < 2 {
                    set_ignore_reason(ConvertErrorFromCpp::ConstructorWithOnlyOneParam);
                }
                if param_details.len() > 2 {
                    set_ignore_reason(ConvertErrorFromCpp::ConstructorWithMultipleParams);
                }
                self.reanalyze_parameter(
                    0,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    Some(ForcedRustConversion::Pointer(
                        PointerRustConversion::FromPinMaybeUninitToPtr,
                    )),
                    sophistication,
                    false,
                    false,
                )
                .unwrap_or_else(&mut set_ignore_reason);
                self.reanalyze_parameter(
                    1,
                    fun,
                    ns,
                    &diagnostic_name,
                    &mut params,
                    &mut param_details,
                    Some(ForcedRustConversion::Pointer(
                        PointerRustConversion::FromPinMoveRefToPtr,
                    )),
                    sophistication,
                    false,
                    true,
                )
                .unwrap_or_else(&mut set_ignore_reason);
            }
            _ => {}
        }

        // Now we can add context to the error, check for a variety of error
        // cases. In each case, we continue to record the API, because it might
        // influence our later decisions to generate synthetic constructors
        // or note whether the type is abstract.
        let reach = Reach::of(fun.facts.cpp_vis);
        if reach == Reach::Nobody {
            set_ignore_reason(ConvertErrorFromCpp::PrivateMethod);
        }
        let externally_callable = reach.anyone();
        if let FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } = &kind {
            if !AccessGate::new(self.parse_callback_results)
                .type_reach(impl_for)
                .anyone()
            {
                set_ignore_reason(ConvertErrorFromCpp::NonPublicNestedType);
            }
        }
        if fun.variadic {
            set_ignore_reason(ConvertErrorFromCpp::Variadic);
        }
        if let Some(err) = fun.facts.calling_convention.refusal() {
            set_ignore_reason(err);
        }
        if let Some(refusal) = fun.facts.attributes.refusal() {
            set_ignore_reason(ConvertErrorFromCpp::RefusedByAttribute(refusal));
        }
        if fun.facts.hidden_elsewhere {
            set_ignore_reason(ConvertErrorFromCpp::HiddenElsewhere);
        }
        // As C++ spells them, which is how the condition names them; both
        // spellings where bindgen renamed one for Rust.
        let parameters: Vec<String> = fun
            .inputs
            .iter()
            .filter_map(|input| match &input.0 {
                syn::FnArg::Typed(typed) => match &*typed.pat {
                    syn::Pat::Ident(ident) => Some(ident.ident.to_string()),
                    _ => None,
                },
                syn::FnArg::Receiver(_) => None,
            })
            .chain(fun.facts.cpp_param_names.iter().flatten().cloned())
            .collect();
        // The second argument is the message, a string literal.
        let message = |condition: &crate::attributes::Attribute| {
            condition
                .arguments
                .get(1)
                .map(|message| format!(" ({message})"))
                .unwrap_or_default()
        };
        if let Some(condition) = fun.facts.attributes.condition_on_arguments(&parameters) {
            set_ignore_reason(ConvertErrorFromCpp::ConditionOnArguments(message(
                condition,
            )));
        } else if let Some((condition, name)) = fun
            .facts
            .attributes
            .condition_through_macro(self.parse_callback_results.macros(), &parameters)
        {
            set_ignore_reason(ConvertErrorFromCpp::ConditionThroughMacro(
                name.to_string(),
                message(condition),
            ));
        }
        // A call by name passing nothing, which needs no object either, is a
        // constant expression; any other call of an immediate function is not.
        if fun.facts.is_consteval
            && !(param_details.is_empty()
                && matches!(
                    kind,
                    FnKind::Function
                        | FnKind::Method {
                            method_kind: MethodKind::Static,
                            ..
                        }
                ))
        {
            set_ignore_reason(ConvertErrorFromCpp::ConstevalFunction);
        }
        let (callback_requests, callback_applied) = if self.analysing_form_without_callback {
            (Vec::new(), Ok(()))
        } else {
            self.apply_callback_directive(
                fun,
                &kind,
                &diagnostic_name,
                &directive_members,
                self.declaring_base(name, fun)
                    .map(|(base, _)| base)
                    .as_ref(),
                bads.is_empty(),
                &params,
                &mut param_details,
            )
        };
        callback_applied.unwrap_or_else(&mut set_ignore_reason);
        if let Some(problem) = bads.into_iter().next() {
            match problem {
                Ok(_) => panic!("No error in the error"),
                Err(problem) => set_ignore_reason(problem),
            }
        } else if let Some(template) = &self.specialization_by_value {
            // Parameters only: the return is converted further down.
            set_ignore_reason(template.by_value_refusal());
        } else if is_assignment_operator {
            // Be careful with the order of this if-else tree. Anything above here means we won't
            // treat it as an assignment operator, but anything below we still consider when
            // deciding which other C++ special member functions are implicitly defined.
            set_ignore_reason(ConvertErrorFromCpp::AssignmentOperator);
        } else if matches!(
            fun.synthetic_cpp,
            Some((CppFunctionBody::Assignment { .. }, _))
        ) && matches!(fun.facts.is_deleted, Some(Explicitness::Defaulted))
        {
            set_ignore_reason(ConvertErrorFromCpp::DefaultedAssignmentOperator);
        } else if return_type_is_reference(&fun.output) {
            set_ignore_reason(ConvertErrorFromCpp::RValueReturn);
        } else if matches!(fun.facts.object.ref_qualifier, CppRefQualifier::RValue) {
            // `void foo() &&` can only be called on an rvalue. autocxx only
            // ever has a reference or a smart pointer to a C++ object, and
            // moving out of one of those isn't something we can express, so
            // there's nothing useful we could generate. `&`-qualified methods
            // are fine, and are handled by forcing a C++ wrapper below.
            set_ignore_reason(ConvertErrorFromCpp::RValueRefQualifiedMethod);
        } else if matches!(fun.facts.is_deleted, Some(Explicitness::Deleted)) {
            // bindgen reports an unavailable comparison operator as deleted.
            set_ignore_reason(if fun.facts.operator().is_some() {
                ConvertErrorFromCpp::UnavailableComparisonOperator
            } else {
                ConvertErrorFromCpp::Deleted
            });
        } else if fun.facts.operator().is_some()
            && (self
                .parse_callback_results
                .comparison_function(&name.name)
                .is_some_and(|function| function.is_consteval)
                || self
                    .parse_callback_results
                    .overloaded_operator_function(&name.name)
                    .is_some_and(|function| function.is_consteval))
        {
            set_ignore_reason(ConvertErrorFromCpp::ConstevalComparisonOperator);
        } else if let Some((operator, stem)) = fun
            .facts
            .operator()
            .zip(operator_rust_stem(fun))
            .filter(|_| self.withheld_operators.contains(&name.name))
        {
            set_ignore_reason(ConvertErrorFromCpp::ComparisonOperatorNameTaken {
                operator: operator.cpp_name().to_string(),
                name: stem.to_string(),
            });
        } else if let Some((
            CppFunctionBody::OperatorCall {
                operator,
                call: OperatorCall::Withheld(reason),
                ..
            },
            _,
        )) = &fun.synthetic_cpp
        {
            set_ignore_reason(ConvertErrorFromCpp::OperatorWithheld {
                operator: overloaded_operator_cpp_name(*operator).to_string(),
                reason: *reason,
            });
        } else if let Some((operator, refusal)) = fun
            .facts
            .operator()
            .and_then(CppOperator::overloaded)
            .and_then(|operator| Some((operator, refused_operator(operator)?)))
        {
            set_ignore_reason(ConvertErrorFromCpp::OperatorRefused {
                operator: overloaded_operator_cpp_name(operator).to_string(),
                reason: refusal,
            });
        } else if let Some((
            CppFunctionBody::NonMemberComparison {
                call: NonMemberComparisonCall::Withheld(refusal),
                ..
            },
            _,
        )) = &fun.synthetic_cpp
        {
            set_ignore_reason(match refusal {
                NonMemberComparisonRefusal::FirstOperandRValueReference => {
                    ConvertErrorFromCpp::ComparisonFirstOperandRValueReference
                }
                NonMemberComparisonRefusal::Contested => {
                    ConvertErrorFromCpp::HiddenFriendComparisonContested
                }
                NonMemberComparisonRefusal::FriendOfAnotherClass => {
                    ConvertErrorFromCpp::HiddenFriendComparisonOfAnotherClass
                }
                NonMemberComparisonRefusal::FirstOperandConverts => {
                    ConvertErrorFromCpp::HiddenFriendComparisonOfConvertingClass
                }
                NonMemberComparisonRefusal::Consteval => {
                    ConvertErrorFromCpp::ConstevalComparisonOperator
                }
            });
        } else {
            match kind {
                // A method whose receiver is one of the types we substitute
                // for something of our own - `std::string` for
                // [`cxx::CxxString`], `rust::Str` for `&str` and so on. The
                // substitute is cxx's to define, so anything we attached to
                // it would be a method on a Rust type we don't own, or worse
                // a `Drop`/`CopyNew`/`MoveNew` impl fighting with the one cxx
                // already provides (google/autocxx#1097). The receiver check
                // has to cover the special member functions as well as the
                // ordinary methods, since those are exactly the ones a C++
                // class declares without the user asking for anything.
                FnKind::Method {
                    ref impl_for,
                    method_kind:
                        MethodKind::Constructor { .. }
                        | MethodKind::Normal
                        | MethodKind::PureVirtual(..)
                        | MethodKind::Virtual(..),
                    ..
                }
                | FnKind::TraitMethod { ref impl_for, .. }
                    if !known_types().is_cxx_acceptable_receiver(impl_for) =>
                {
                    set_ignore_reason(ConvertErrorFromCpp::UnsupportedReceiver);
                }
                FnKind::Method { ref impl_for, .. }
                    if !self.is_on_allowlist(impl_for)
                        && !self.instantiable_concrete_types.contains(impl_for)
                        && !self.function_value_types.contains_key(impl_for) =>
                {
                    // Bindgen will output methods for types which have been encountered
                    // virally as arguments on other allowlisted types. But we don't want
                    // to generate methods unless the user has specifically asked us to.
                    // It may, for instance, be a private type.
                    //
                    // An `instantiable!` concrete template instantiation is
                    // exempt because the allowlist usually cannot name it:
                    // autocxx invents the name of an instantiation it meets,
                    // and the user asks for one by naming the typedef which
                    // resolves to it. (A `concrete!` type is the exception -
                    // the user named it, and `is_on_allowlist` says so.) Nor
                    // can this let anything unasked-for through, since bindgen
                    // reports no members at all for a class template: every
                    // method such a type has is one autocxx synthesized for
                    // it. See google/autocxx#723. A function value type is
                    // exempt likewise: its members are autocxx's own.
                    set_ignore_reason(ConvertErrorFromCpp::MethodOfNonAllowlistedType);
                }
                FnKind::Method { ref impl_for, .. } | FnKind::TraitMethod { ref impl_for, .. } => {
                    if fun.facts.object.explicit_object {
                        set_ignore_reason(ConvertErrorFromCpp::ExplicitObjectMemberFunction);
                    }
                    if receiver_is_refused(fun.facts.object.is_volatile) {
                        set_ignore_reason(ConvertErrorFromCpp::VolatileMemberFunction);
                    }
                    if let Some(target) = fun.facts.conversion_target() {
                        if let Err(reason) = target.operator_spelling() {
                            set_ignore_reason(ConvertErrorFromCpp::ConversionTargetNotSpellable {
                                target: target.canonical.clone(),
                                reason: reason.to_string(),
                            });
                        }
                    }
                    if self.is_generic_type(impl_for) {
                        set_ignore_reason(ConvertErrorFromCpp::MethodOfGenericType);
                    }
                }
                FnKind::Function => {}
            }
        }

        // The name we use within the cxx::bridge mod may be different
        // from both the C++ name and the Rust name, because it's a flat
        // namespace so we might need to prepend some stuff to make it unique.
        let cxxbridge_name = self.get_cxx_bridge_name(
            match kind {
                FnKind::Method { ref impl_for, .. } | FnKind::TraitMethod { ref impl_for, .. } => {
                    Some(impl_for.get_final_item())
                }
                FnKind::Function => None,
            },
            &rust_name,
            ns,
        );

        // bindgen reports an original C++ name for every function it emits, so
        // both of the following fall back on `rust_name` only where no such
        // report reached us. In the ordinary pipeline that means a function
        // autocxx synthesized: across the whole integration suite, every one
        // is a cast, an allocator or a special member autocxx filled in, and
        // none of those has a C++ original for these two to be wrong about.
        // Nothing carries either value into the output for one of them, at
        // that: each needs a C++ wrapper, which suppresses the `#[cxx_name]`
        // `api_name_cpp_override` would otherwise produce (see `gen_function`),
        // and takes its body from `synthetic_cpp`, as a cast or an allocator
        // does, or from a kind - constructor, destructor - whose body names a
        // type rather than a function.
        //
        // `conversion_tests` reaches the same fallback by another route: it
        // converts a hand-written bindgen mod with no callback results
        // recorded at all, so an ordinary function pasted in there has no
        // reported name either, and codegen may well call the C++ name from
        // here. That is right too - such a mod stands for C++ which spells the
        // function the way bindgen's identifier does.
        let api_name_cpp_override = match cpp_original_name {
            Some(name) => Some(name.clone()),
            None if cxxbridge_name != rust_name => Some(
                CppOriginalName::from_function_without_a_reported_cpp_name(&rust_name),
            ),
            None => None,
        };
        let underlying_cpp_function_name = match (cpp_original_name, fun.facts.operator()) {
            _ if fun.facts.is_call_operator() => CppEffectiveName::of_call_operator(),
            (_, Some(operator)) => CppEffectiveName::of_operator(operator),
            (Some(name), None) => name.to_effective_name(),
            (None, None) => CppEffectiveName::from_function_without_a_reported_cpp_name(&rust_name),
        };
        let mut cxxbridge_name = make_ident(&cxxbridge_name);

        let mut return_converted = true;
        let mut return_analysis = self
            .convert_function_return(fun, ns, &diagnostic_name, sophistication)
            .unwrap_or_else(|err| {
                return_converted = false;
                set_ignore_reason(err);
                ReturnTypeAnalysis::default()
            });
        let member_signature = if return_converted {
            member_signature(
                fun,
                &param_details,
                receiver_mutability,
                &return_analysis,
                |ty| self.type_converter.declared_type_spelling(ty),
            )
        } else {
            Err(InexactSignature::Unspellable("return type".to_string()))
        };
        // As the type of a pointer to a member function, which not every
        // convention may be declared for.
        let member_pointer_signature = match fun.facts.calling_convention.without_member_pointers()
        {
            Some(name) if member_signature.is_ok() => {
                Err(InexactSignature::MemberPointerConvention(name.to_string()))
            }
            _ => member_signature.clone(),
        };
        let (receiverless_signature, receiverless_inexact) = match kind {
            FnKind::Function
            | FnKind::Method {
                method_kind: MethodKind::Static,
                ..
            } if return_converted => {
                match exact_signature(fun, &param_details, None, &return_analysis, |ty| {
                    self.type_converter.declared_type_spelling(ty)
                }) {
                    Ok(signature) => (Some(signature), None),
                    Err(inexact) => (None, Some(inexact)),
                }
            }
            _ => (None, None),
        };
        let mut deps = params_deps;
        deps.extend(return_analysis.deps.drain(..));
        let declared_return = return_analysis.declared.take();
        let returned_instantiation = return_analysis.returned_instantiation.take();

        // Sometimes, the return type will actually be a value type
        // for which we instead want to _pass_ a pointer into which the value
        // can be constructed. Handle that case here.
        if let Some((extra_param, extra_param_details)) = return_analysis.placement_param_needed {
            param_details.push(extra_param_details);
            params.push(extra_param);
        }

        // A `scope = manual` callback hands its handle back beside the result,
        // which a function building its result in place - a constructor, or
        // one returning a class by value - hands back as a recipe instead.
        let builds_in_place = param_details
            .iter()
            .any(|pd| pd.is_placement_return_destination)
            || matches!(
                kind,
                FnKind::Method {
                    method_kind: MethodKind::Constructor { .. },
                    ..
                }
            );
        if builds_in_place
            && param_details.iter().any(|pd| {
                pd.conversion
                    .context_closure_glue()
                    .is_some_and(|glue| glue.scope == autocxx_parser::CallbackScope::Manual)
            })
        {
            set_ignore_reason(ConvertErrorFromCpp::CallbackManualInPlace);
        }

        // Nothing orders an access to a variable C++ may write against one
        // on another thread.
        let requires_unsafe = if matches!(
            fun.synthetic_cpp,
            Some((
                CppFunctionBody::VariableRead {
                    unsynchronized: true,
                    ..
                } | CppFunctionBody::VariableWrite(_),
                _
            ))
        ) {
            UnsafetyNeeded::Always
        } else {
            self.should_be_unsafe(&param_details, &kind)
        };

        // The refusal further up caught a `T&&` return spelled out, which
        // reaches us as one of bindgen's markers. Behind a typedef it does
        // not: it arrives as an ordinary path, and only the type converter,
        // having resolved the alias, can say what it was. So say it again
        // here, for the same reason: the shim such a function would need has
        // to turn the `T&&` it returned into a pointer, and `&` wants an
        // lvalue, so the result would first have to be given a name - which
        // a wrapper body, one expression built around the call, has nowhere
        // to put. A subclass peer's override is unaffected - it
        // is generated for a pure virtual method whether or not the
        // superclass got a binding, and goes the other way about. See
        // google/autocxx#1363 for the parameter half of the same story.
        //
        // Not for an assignment operator, though. The chain above classifies
        // one before it ever looks at the return type, and relabelling it here
        // would lose the reason that gets read back. Nothing escapes by
        // leaving it alone - the function is ignored either way, which is all
        // this refusal is for.
        if return_analysis.was_rvalue_reference && !is_assignment_operator {
            set_ignore_reason(ConvertErrorFromCpp::RValueReturn);
        }

        // The following sections reject some types of function because of the arrangement
        // of Rust references. We could lift these restrictions when/if we switch to using
        // CppRef to represent C++ references.
        //
        // Both skip an assignment operator for the same reason as the refusal
        // above, and both would otherwise relabel every one there is:
        // `T& operator=(const T&)` returns a mutable reference and takes two
        // references, so it fails the first count for having more than one and
        // would have failed the second had it taken one fewer.
        //
        // A `returns_borrow_from!` directive answers both counts at once: it
        // is the user saying which input the output borrows from, which is the
        // one thing neither the C++ declaration nor autocxx can work out. It
        // is asked only where the return really is a reference, so a directive
        // naming a function which returns anything else has nothing to promise
        // about and leaves that function exactly as it was.
        //
        // `unsettled_reference_return` is what this decides, kept apart from
        // the reason the function is ignored for because a later refusal can
        // replace that, and a subclass override is ruled out by this one
        // whatever else is wrong: see `analyze_foreign_fn_and_subclasses`.
        //
        // A reference with no input it could borrow from - a singleton's
        // `static T& instance()` - is bound instead, as an `unsafe fn` whose
        // caller picks the lifetime: see `unbounded_reference_return`.
        let mut unsettled_reference_return = None;
        let mut unbounded_reference_return = false;
        if return_analysis.was_reference && !is_assignment_operator {
            let undirected = undirected_reference_refusal(
                &param_details,
                &directive_name_for(&kind, &diagnostic_name),
                return_analysis.was_mutable_reference,
            );
            if undirected.is_none() {
                name_sole_lender(&mut param_details);
            }
            let has_no_source = matches!(
                undirected,
                Some(
                    ConvertErrorFromCpp::NoInputReference(_)
                        | ConvertErrorFromCpp::NoMutableInputReference(_)
                )
            );
            // Told apart from a directive which settles the question and is
            // refused for another reason, which has a diagnostic of its own.
            let mut directive_settles_nothing = |err: ConvertErrorFromCpp| {
                if undirected.is_some() {
                    unsettled_reference_return = Some(err.clone());
                }
                set_ignore_reason(err);
            };
            let directed = self.borrow_source_by_directive(
                &kind,
                &diagnostic_name,
                &directive_members,
                self.declaring_base(name, fun)
                    .map(|(base, _)| base)
                    .as_ref(),
            );
            // Where no directive says, `[[clang::lifetimebound]]` may: it
            // settles the count only if every parameter it marks is a
            // reference the returned one can borrow from.
            let marked = if matches!(directed, BorrowSourceMatch::None)
                && undirected.is_some()
                && self
                    .borrow_source_on_subclassed_virtual(
                        &kind,
                        &directive_name_for(&kind, &diagnostic_name),
                    )
                    .is_none()
            {
                lifetimebound_sources(
                    fun,
                    &param_details,
                    &params,
                    &directive_name_for(&kind, &diagnostic_name),
                    return_analysis.was_mutable_reference,
                )
            } else {
                Vec::new()
            };
            match directed {
                BorrowSourceMatch::None if !marked.is_empty() => {
                    for index in marked {
                        if let Some(param) = param_details.get_mut(index) {
                            param.is_borrow_source = true;
                        }
                    }
                }
                BorrowSourceMatch::None if has_no_source => {
                    unsettled_reference_return.clone_from(&undirected);
                    unbounded_reference_return = true;
                }
                BorrowSourceMatch::None => {
                    // A reference an overloaded operator, `operator=` among
                    // them, returns beside more than one reference it takes
                    // is taken to borrow from all of them, unless a directive
                    // says which: C++ does not say, and no operator's
                    // convention is binding. A mutable one borrows from the
                    // mutable ones, which alone C++ hands out a mutable
                    // reference into without a `const_cast`.
                    let returns_mutable = return_analysis.was_mutable_reference;
                    let operands = operand_borrow_sources(&param_details, &params, returns_mutable);
                    let sources = Some(operands)
                        .filter(|sources| {
                            matches!(
                                undirected,
                                Some(
                                    ConvertErrorFromCpp::MultipleInputReferences(_)
                                        | ConvertErrorFromCpp::MultipleMutableInputReferences(_)
                                )
                            ) && (fun
                                .facts
                                .operator()
                                .and_then(CppOperator::overloaded)
                                .is_some()
                                || matches!(
                                    fun.synthetic_cpp,
                                    Some((CppFunctionBody::Assignment { .. }, _))
                                ))
                                && !sources.is_empty()
                                && self
                                    .borrow_source_on_subclassed_virtual(
                                        &kind,
                                        &directive_name_for(&kind, &diagnostic_name),
                                    )
                                    .is_none()
                        })
                        .and_then(|sources| {
                            sources
                                .iter()
                                .map(|source| {
                                    resolve_borrow_source(
                                        source,
                                        &fun.facts.cpp_param_names,
                                        &param_details,
                                        &params,
                                        &directive_name_for(&kind, &diagnostic_name),
                                        returns_mutable,
                                    )
                                    .ok()
                                })
                                .collect::<Option<Vec<usize>>>()
                        });
                    match (sources, undirected.clone()) {
                        (Some(sources), _) => {
                            for index in sources {
                                param_details[index].is_borrow_source = true;
                            }
                        }
                        (None, Some(err)) => directive_settles_nothing(err),
                        (None, None) => {}
                    }
                }
                BorrowSourceMatch::Conflict(first, second) => {
                    directive_settles_nothing(ConvertErrorFromCpp::ConflictingBorrowSources {
                        function: directive_name_for(&kind, &diagnostic_name),
                        first: first.to_string(),
                        second: second.to_string(),
                    });
                }
                BorrowSourceMatch::One(source) => match resolve_borrow_source(
                    &source,
                    &fun.facts.cpp_param_names,
                    &param_details,
                    &params,
                    &directive_name_for(&kind, &diagnostic_name),
                    return_analysis.was_mutable_reference,
                ) {
                    Ok(index) => match self.borrow_source_on_subclassed_virtual(
                        &kind,
                        &directive_name_for(&kind, &diagnostic_name),
                    ) {
                        Some(err) => set_ignore_reason(err),
                        None => param_details[index].is_borrow_source = true,
                    },
                    // The named parameter does not resolve on this declaration,
                    // so the directive does not cover this overload. It is
                    // analysed exactly as if no directive had been written -
                    // the directive is monotone, never taking away a binding
                    // that worked - and where that analysis still declines it,
                    // the stub carries the directive's own message, which says
                    // both that the lifetime could not be deduced and why the
                    // directive did not settle it. `self` failing to resolve
                    // counts only for a member function, where a static
                    // overload can sit in a set with instance ones; on a free
                    // function no overload could ever have a receiver, so that
                    // is a mistake in the directive and stays refused.
                    Err(err)
                        if matches!(err, ConvertErrorFromCpp::BorrowSourceNotAParameter { .. })
                            || (matches!(
                                err,
                                ConvertErrorFromCpp::BorrowSourceHasNoReceiver { .. }
                            ) && !matches!(kind, FnKind::Function)) =>
                    {
                        if has_no_source {
                            unsettled_reference_return.clone_from(&undirected);
                            unbounded_reference_return = true;
                        } else if undirected.is_some() {
                            directive_settles_nothing(err);
                        }
                    }
                    Err(err) => directive_settles_nothing(err),
                },
            }
        }

        // Under `unsafe_references_wrapped` the reference comes back as a
        // `CppMutRef` or `CppRef`, which promises nothing about aliasing or
        // lifetime, so it binds as any other reference return there. A Rust
        // reference is what needs the caller's word, and calling the function
        // twice would mint a second `&mut` to one object, so no `safety!`
        // policy makes it safe.
        let unbounded_reference_return = (unbounded_reference_return
            && !self.config.unsafe_policy.requires_cpprefs())
        .then_some(if return_analysis.was_mutable_reference {
            UnboundedReferenceReturn::Mutable
        } else {
            UnboundedReferenceReturn::Shared
        });
        // Nor does any Rust signature say C++ keeps a reference past the call.
        let requires_unsafe =
            if unbounded_reference_return.is_some() || fun.facts.attributes.captures_argument() {
                UnsafetyNeeded::Always
            } else {
                requires_unsafe
            };
        let returns_reference = return_analysis.was_reference;
        let mut ret_type = return_analysis.rt;
        let ret_type_conversion = return_analysis.conversion;
        let ret_type_was_const = return_analysis.was_const;
        let ret_type_returned_by_wrapper = return_analysis.returned_by_wrapper;
        let returns_const_value =
            ret_type_was_const && !returns_reference && !return_analysis.was_rvalue_reference;

        // Do we need to convert either parameters or return type?
        let param_conversion_needed = param_details.iter().any(|b| b.conversion.cpp_work_needed());
        let any_param_pointee_was_volatile = param_details
            .iter()
            .any(|b| b.conversion.pointee_was_volatile());
        let any_param_has_buried_volatile = param_details.iter().any(|b| b.has_buried_volatile);
        let ret_type_conversion_needed = ret_type_conversion
            .as_ref()
            .is_some_and(TypeConversionPolicy::cpp_work_needed);
        let return_needs_rust_conversion = ret_type_conversion
            .as_ref()
            .is_some_and(TypeConversionPolicy::rust_work_needed);

        // See https://github.com/dtolnay/cxx/issues/878 for the reason for this next line.
        let cpp_name_incompatible_with_cxx =
            cpp_original_name.is_some_and(|n| validate_ident_ok_for_rust(n).is_err());

        // Check if this function is marked as potentially throwing C++ exceptions.
        // A method is asked about only with the class name prepended (e.g.,
        // "MyClass::method"), exactly as `block_functions!` asks.
        // Every spelling the class answers to, because a nested class has two:
        // the `Outer_Inner` bindgen flattened it into and the `Outer::Inner`
        // C++ itself uses, and the designation is written by whoever wrote the
        // C++. See google/autocxx#1422 for the same two spellings in
        // `generate!`.
        //
        // Every name below is asked about, and no `||` short-circuits past
        // one, because the config records a designation as matched where it
        // answers the question. Stopping at the first name which answers would
        // leave a second designation naming this same function by another of
        // its spellings looking as though it matched nothing, and
        // `confirm_name_matching_directives_matched` would refuse it.
        //
        // The class-less name is a free function's, and never a method's: a
        // method's diagnostic name keeps the namespaces while dropping the
        // class, so asking under it would let `throws!("ns::f")` designate the
        // method `ns::C::f` - and count itself matched - with no free function
        // `ns::f` in sight. A method answers only under the spellings of its
        // class below, which is also how a name written with no namespaces at
        // all still reaches it: the throws list matches any tail of the name
        // asked about. Same rule as `is_blocked_by_directive`.
        let designated_by_own_name = match kind {
            FnKind::Function => self
                .config
                .throws_designation(&diagnostic_name.to_cpp_name()),
            _ => None,
        };
        let designated_by_class = match &kind {
            FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => {
                let mut designated = None;
                for spelling in self.nested_cpp_names.spellings(impl_for) {
                    for member in &directive_members {
                        designated = ThrowsDesignation::strongest(
                            designated,
                            self.config
                                .throws_designation(&NestedCppNames::member_spelling(
                                    &spelling, member,
                                )),
                        );
                    }
                }
                // A template instantiation's own name is autocxx's invention;
                // the C++ author names it by a typedef. A constructor is named
                // after the class it constructs, so after the typedef too.
                let is_constructor = matches!(
                    kind,
                    FnKind::Method {
                        method_kind: MethodKind::Constructor { .. },
                        ..
                    }
                );
                for alias in self
                    .concrete_type_aliases
                    .get(impl_for)
                    .into_iter()
                    .flatten()
                {
                    let spellings: Vec<String> = self.nested_cpp_names.spellings(alias).collect();
                    // The C++ spelling comes last, and its final component is
                    // the alias's own name where bindgen flattened a nesting.
                    let constructor_name = [spellings
                        .last()
                        .and_then(|spelling| spelling.rsplit("::").next())
                        .unwrap_or_else(|| alias.get_final_item())
                        .to_string()];
                    let members = if is_constructor {
                        &constructor_name[..]
                    } else {
                        &directive_members[..]
                    };
                    for spelling in &spellings {
                        for member in members {
                            designated = ThrowsDesignation::strongest(
                                designated,
                                self.config
                                    .throws_designation(&NestedCppNames::member_spelling(
                                        spelling, member,
                                    )),
                            );
                        }
                    }
                }
                designated
            }
            FnKind::Function => None,
        };
        // A member imported from a base class, which the C++ author designates
        // under the name they wrote it with - the base's. The checks above see
        // only the class it was imported into, which the author never wrote at
        // all.
        //
        // Asked over the base's spellings rather than over the one the shim's
        // cast writes, which for a nested base is the C++ spelling alone. This
        // binding and the base's own are the same C++ function, so the two
        // answer to the same set of names; asking about fewer would make a
        // designation mean one thing written `Outer::Base::foo` and another
        // written `Outer_Base::foo`.
        // An instantiation answers under its typedefs too, as its own members
        // do above.
        let designated_on_base = |base: &QualifiedName, method: &CppEffectiveName| {
            let mut designated = None;
            let aliases = self.concrete_type_aliases.get(base).into_iter().flatten();
            for spelling in std::iter::once(base)
                .chain(aliases)
                .flat_map(|name| self.nested_cpp_names.spellings(name))
            {
                designated = ThrowsDesignation::strongest(
                    designated,
                    self.config
                        .throws_designation(&NestedCppNames::member_spelling(
                            &spelling,
                            method.to_string_for_cpp_generation(),
                        )),
                );
            }
            designated
        };
        let designated_by_base = self
            .declaring_base(name, fun)
            .and_then(|(base, method)| designated_on_base(&base, &method));
        let designation = ThrowsDesignation::strongest(
            ThrowsDesignation::strongest(designated_by_own_name, designated_by_class),
            designated_by_base,
        );
        // A wildcard passes over what it cannot or need not make fallible: a
        // function a Rust subclass reaches through traits whose methods return
        // plain values, and an accessor, which reads storage. A request naming
        // either is honoured as before; where that breaks the subclass's
        // traits, `confirm_no_throws_on_subclassed_virtual` says so.
        let overridden_from_rust = self.overridden_from_rust(
            &kind,
            fun,
            sophistication,
            &rust_name,
            returns_reference,
            unsettled_reference_return.as_ref(),
        );
        let reads_storage = matches!(
            fun.synthetic_cpp,
            Some((
                CppFunctionBody::FieldRead(_)
                    | CppFunctionBody::FieldWrite(_)
                    | CppFunctionBody::VariableRead { .. }
                    | CppFunctionBody::VariableWrite(_)
                    | CppFunctionBody::VariableAddress(_),
                _
            ))
        );
        let designated_as_throwing = match &designation {
            None => false,
            Some(ThrowsDesignation::Wildcard) => !reads_storage && !overridden_from_rust,
            Some(ThrowsDesignation::Named(_)) => true,
        };
        let named_throws_request = match designation {
            Some(ThrowsDesignation::Named(request)) => Some(request),
            _ => None,
        };
        // A designation cannot be honoured for a function whose Rust shape is
        // fixed by a trait we do not own. Every one of these implements a
        // `moveit` trait, `Drop` or `MakeCppStorage`, and none of those has a
        // method which returns a `Result`; wrapping the return type in one
        // anyway produces an impl which does not match its trait.
        //
        // This matters because `throws!("MyClass::MyClass")` designates every
        // constructor sharing that C++ name, which includes a copy or move
        // constructor the class declares for itself. Those become
        // `moveit::CopyNew` and `moveit::MoveNew`, whose `copy_new` and
        // `move_new` return nothing, so the exception has nowhere to go and a
        // copy or move constructor which throws still terminates the process.
        // Making them fallible needs fallible counterparts of those traits,
        // which `moveit` does not have. A destructor is the same story via
        // `Drop` - and is implicitly `noexcept` in C++ anyway, so throwing from
        // one calls `std::terminate` before autocxx is involved at all.
        let designation_can_be_honoured = !matches!(kind, FnKind::TraitMethod { .. });
        // `std::function::operator()` throws `std::bad_function_call` when
        // empty and passes on whatever its target throws. A copy may throw
        // whatever copying its target throws or fail to allocate.
        let calls_function_value = matches!(
            fun.synthetic_cpp,
            Some((
                CppFunctionBody::FunctionValueCall | CppFunctionBody::FunctionValueCopy,
                _
            ))
        );
        // An entry point handed a function value for a `std::function` taken
        // by value copies it before the call, which may throw likewise.
        let copies_function_value = fun.function_type_params.iter().flatten().any(|param| {
            param.function_value
                && param.passing == Passing::Value
                && param.signature.pointer.is_none()
        });
        let may_throw = (designated_as_throwing && designation_can_be_honoured)
            || calls_function_value
            || copies_function_value;

        // If possible, we'll put knowledge of the C++ API directly into the cxx::bridge
        // mod. However, there are various circumstances where cxx can't work with the existing
        // C++ API and we need to create a C++ wrapper function which is more cxx-compliant.
        // That wrapper function is included in the cxx::bridge, and calls through to the
        // original function.
        let wrapper_needed_for_cxx = match kind {
            FnKind::Method {
                method_kind:
                    MethodKind::Static
                    | MethodKind::Constructor { .. }
                    | MethodKind::Virtual(_)
                    | MethodKind::PureVirtual(_),
                ..
            }
            | FnKind::TraitMethod {
                kind:
                    TraitMethodKind::CopyConstructor
                    | TraitMethodKind::MoveConstructor
                    | TraitMethodKind::Destructor,
                ..
            } => true,
            FnKind::Method { .. } if cxxbridge_name != rust_name => true,
            // cxx calls a method through a pointer-to-member-function, and a
            // pointer-to-member type can't carry a ref-qualifier, so the C++
            // it generates for `void foo() &` doesn't compile. Our own wrapper
            // calls the method directly on an lvalue, which is fine.
            // google/autocxx#837.
            _ if matches!(fun.facts.object.ref_qualifier, CppRefQualifier::LValue) => true,
            _ if param_conversion_needed => true,
            _ if ret_type_conversion_needed => true,
            // cxx takes the address of every function it declares, and a
            // top-level `const` on the return type is part of the function's
            // type, so `int (*f$)() = ::f;` does not compile for a `const int
            // f()`. Our own wrapper returns the unqualified type - which the
            // caller is copying out of C++ anyway - and calls through.
            // google/autocxx#1191. `volatile` on a return type is part of the
            // function's type in exactly the same way, and the value has been
            // copied out of C++ by the time the wrapper returns it, so there is
            // nothing left for the qualifier to govern.
            _ if ret_type_returned_by_wrapper => true,
            // A `volatile` *pointee* is part of the function's type too, and
            // the bridge cannot spell it, so `void (*f$)(T*) = ::f;` is
            // rejected for a `void f(volatile T*)`. Unlike the cases above the
            // conversion which answers this is Rust-side only - the wrapper's
            // own C++ parameter is unqualified and the call adds the qualifier
            // back - so nothing else here asks for the wrapper this needs.
            _ if any_param_pointee_was_volatile => true,
            // A `volatile` deeper than the pointee is part of the function's
            // type as well, with nothing on the Rust side to convert: the
            // bridge names `T* const*` for a `volatile T* const*`, cxx's
            // `void (*f$)(T* const*) = ::f;` is rejected, and the call our
            // wrapper makes is what adds the qualifier. A static or a virtual
            // method got that wrapper for other reasons, which is the only
            // reason this shape ever worked.
            _ if any_param_has_buried_volatile => true,
            // cxx names the C++ function in the shim it generates, and a
            // deprecated function drawn from a file autocxx does not write is
            // a `-Wdeprecated-declarations` nobody can silence. Our own
            // wrapper is in a file we do write, so the pragma which silences
            // it can go around the one line which names the function - and the
            // marker moves to the Rust side, where `#[deprecated]` warns the
            // caller who actually asked for it.
            // google/autocxx#1403.
            _ if fun.facts.attributes.is_deprecated() => true,
            _ if cpp_name_incompatible_with_cxx => true,
            _ if fun.synthetic_cpp.is_some() => true,
            // The function takes a `std::function`, which the wrapper copies
            // from the function value it is handed where it is by value.
            _ if fun
                .function_type_params
                .iter()
                .flatten()
                .any(|param| param.function_value) =>
            {
                true
            }
            // cxx calls a function by name, and a conversion function's is
            // `operator` and a type.
            _ if fun.facts.conversion_target().is_some() => true,
            // cxx calls a function by name, and a call operator's is
            // `operator()`.
            _ if fun.facts.is_call_operator() => true,
            // cxx takes the address of every function it declares, which C++
            // refuses for an immediate function. Our wrapper calls it by name.
            _ if fun.facts.is_consteval => true,
            // cxx takes that address into a pointer of the default calling
            // convention, which C++ refuses for a function declared with
            // another. Our wrapper calls it by name.
            _ if !fun.facts.calling_convention.is_default() => true,
            // And a comparison operator's is `operator==` or the like.
            _ if fun.facts.operator().is_some() => true,
            // A function with internal linkage has no symbol for Rust to link
            // against. Our wrapper is in a file which includes the header, so
            // it calls that file's own copy.
            _ if fun.facts.has_internal_linkage() => true,
            // An attribute may forbid taking the address cxx would take.
            _ if fun.facts.attributes.needs_wrapper() => true,
            // The Rust wrapper returning `!` takes the method's name, so the
            // bridge declaration it calls needs another, which a C++ wrapper
            // has.
            _ if returns_never(fun, &kind) => true,
            _ => false,
        };
        // cxx's shim turns only a `std::exception` into an `Err`, and anything
        // else thrown through it meets `noexcept` and terminates. Our wrapper
        // catches the rest.
        let wrapper_function_needed =
            wrapper_needed_for_cxx || may_throw || self.force_wrapper_generation;
        // A wrapper which exists only to catch calls its target as cxx would
        // have: through a pointer typed with the target's signature, which
        // picks the same overload a call by name may find ambiguous.
        let call_through_typed_pointer = may_throw && !wrapper_needed_for_cxx;
        // A call by name chooses among the declarations sharing it by
        // overload resolution, which default arguments can make ambiguous:
        // `foo(int)` beside `foo(int, int = 0)`.
        let overloaded = self
            .bindgen_declarations
            .get(&(
                signature_check::declaration_scope(name, fun),
                signature_check::member_key(name, fun),
            ))
            .is_some_and(|count| *count > 1)
            || self
                .using_declared_statics
                .get(&name.name)
                .is_some_and(|import| import.exact)
            // Beside the members a using-declaration of its name brings in,
            // what a call by name finds depends on which of them C++ deems
            // hidden, and MSVC hides fewer: a base's static member is not
            // hidden there by a `const` one of the class taking the same
            // parameters.
            || (matches!(fun.provenance, Provenance::Bindgen)
                && signature_check::receiver_class(fun).is_some_and(|class| {
                    self.parse_callback_results
                        .usings()
                        .class_declares(&class, &signature_check::member_key(name, fun))
                }));
        let is_static = matches!(
            kind,
            FnKind::Method {
                method_kind: MethodKind::Static,
                ..
            }
        );
        let selects_among_call_operators = fun.facts.is_call_operator() && !is_static && overloaded;
        // Through a pointer typed with this declaration. Where its type cannot
        // be written exactly, the call by name stays. A member comparison
        // operator is always called so: overload resolution among a class's
        // own may be ambiguous, between `operator==(int)` and
        // `operator==(const int&)`.
        let instantiation_member_signature = match &fun.synthetic_cpp {
            // Refused already, with a reason of their own.
            Some((CppFunctionBody::InstantiationMemberCall { .. }, _))
                if fun.facts.object.explicit_object
                    || receiver_is_refused(fun.facts.object.is_volatile) =>
            {
                None
            }
            Some((CppFunctionBody::InstantiationMemberCall { is_static, .. }, _)) => {
                Some(if fun.facts.is_consteval {
                    Err("it is `consteval`, so its address may not be taken".to_string())
                } else if *is_static {
                    receiverless_signature
                        .clone()
                        .ok_or_else(|| "autocxx could not convert its return type".to_string())
                } else {
                    member_pointer_signature
                        .clone()
                        .map_err(|inexact| inexact.to_string())
                })
            }
            _ => None,
        };
        let exact_overload_call = if !(overloaded || fun.facts.operator().is_some())
            || fun.facts.is_call_operator()
            || fun.facts.conversion_target().is_some()
            // Its address may not be taken.
            || fun.facts.is_consteval
        {
            None
        } else {
            match &kind {
                // `&f` and `&C::f` are refused for some attributes,
                // `pass_object_size` on a parameter for one.
                FnKind::Function
                    if !self.namespace_function_address_may_be_taken(
                        ns,
                        underlying_cpp_function_name.to_string_for_cpp_generation(),
                    ) =>
                {
                    None
                }
                FnKind::Method { impl_for, .. }
                    if !self.member_function_address_may_be_taken(
                        impl_for,
                        underlying_cpp_function_name.to_string_for_cpp_generation(),
                    ) =>
                {
                    None
                }
                FnKind::Function => receiverless_signature.map(|signature| {
                    (
                        CppFunctionBody::ExactFunctionCall {
                            ns: ns.clone(),
                            class: None,
                            function: underlying_cpp_function_name.clone(),
                            signature: Box::new(signature),
                        },
                        CppFunctionKind::Function,
                    )
                }),
                FnKind::Method {
                    impl_for,
                    method_kind: MethodKind::Static,
                } => receiverless_signature.map(|signature| {
                    (
                        CppFunctionBody::ExactFunctionCall {
                            ns: ns.clone(),
                            class: Some(impl_for.clone()),
                            function: underlying_cpp_function_name.clone(),
                            signature: Box::new(signature),
                        },
                        CppFunctionKind::Function,
                    )
                }),
                // No construction can be told which constructor to call.
                FnKind::Method {
                    method_kind: MethodKind::Constructor { .. },
                    ..
                } => None,
                FnKind::Method { .. } => {
                    let class = param_details.iter().find_map(|pd| pd.self_type.clone());
                    match (&member_pointer_signature, class) {
                        (Ok(exact), Some((class, _))) => Some((
                            CppFunctionBody::ExactMemberCall {
                                class,
                                method: underlying_cpp_function_name.clone(),
                                signature: Box::new(exact.clone()),
                            },
                            CppFunctionKind::Method,
                        )),
                        _ => None,
                    }
                }
                FnKind::TraitMethod { .. } => None,
            }
        };

        let cpp_wrapper = if wrapper_function_needed {
            // Generate a new layer of C++ code to wrap/unwrap parameters
            // and return values into/out of std::unique_ptrs.
            cxxbridge_name = make_ident(generated_names::function_wrapper(
                self.config,
                &cxxbridge_name.to_string(),
            ));
            // A conversion function whose target cannot be written down has
            // been refused above, and takes the default body unemitted.
            let conversion_call = fun.facts.conversion_target().and_then(|target| {
                Some((
                    CppFunctionBody::ConversionFunctionCall {
                        target: target.operator_type()?.clone(),
                    },
                    CppFunctionKind::Method,
                ))
            });
            // Through a pointer typed with this declaration, where the class
            // has others a call by name might resolve to instead.
            let exact_call_operator = if selects_among_call_operators {
                let class = param_details.iter().find_map(|pd| pd.self_type.clone());
                match (&member_pointer_signature, class) {
                    (Ok(exact), Some((class, _))) => Some((
                        CppFunctionBody::ExactMemberCall {
                            class,
                            method: CppEffectiveName::of_call_operator(),
                            signature: Box::new(exact.clone()),
                        },
                        CppFunctionKind::Method,
                    )),
                    // The other reasons a signature is inexact refuse the
                    // function already.
                    (Err(inexact @ InexactSignature::QualifiedReturn), _) => {
                        set_ignore_reason(ConvertErrorFromCpp::OverloadedCallOperatorInexact(
                            inexact.to_string(),
                        ));
                        None
                    }
                    _ => None,
                }
            } else {
                None
            };
            // A static member a using-declaration brings in beside others of
            // its name has no call by name to fall back on.
            if exact_overload_call.is_none()
                && fun.synthetic_cpp.is_none()
                && self
                    .using_declared_statics
                    .get(&name.name)
                    .is_some_and(|import| import.exact)
            {
                set_ignore_reason(ConvertErrorFromCpp::OverloadInexact(
                    receiverless_inexact.map_or_else(
                        || "its address may not be taken".to_string(),
                        |inexact| inexact.to_string(),
                    ),
                ));
            }
            // A member comparison operator which cannot be called through a
            // pointer of its type is called by name, which only a class
            // declaring no other of its kind selects it by.
            if fun.facts.operator().is_some()
                && fun.synthetic_cpp.is_none()
                && exact_overload_call.is_none()
                && overloaded
            {
                let inexact = member_pointer_signature.as_ref().err().map_or_else(
                    || "its address may not be taken".to_string(),
                    ToString::to_string,
                );
                set_ignore_reason(match fun.facts.operator() {
                    Some(CppOperator::Overloaded(_)) => {
                        ConvertErrorFromCpp::OperatorInexact(inexact)
                    }
                    _ => ConvertErrorFromCpp::ComparisonOperatorInexact(inexact),
                });
            }
            let mut synthetic_cpp = fun
                .synthetic_cpp
                .clone()
                .or(conversion_call)
                .or(exact_call_operator)
                .or(exact_overload_call);
            // The pointer's type is the operator's own, its first parameter the
            // receiver's reference.
            if let Some((
                CppFunctionBody::NonMemberComparison {
                    call:
                        NonMemberComparisonCall::Named {
                            signature: signature @ None,
                            ..
                        },
                    ..
                },
                _,
            )) = &mut synthetic_cpp
            {
                match &member_signature {
                    Ok(exact) => *signature = Some(Box::new(exact.clone())),
                    Err(inexact) => set_ignore_reason(
                        ConvertErrorFromCpp::ComparisonOperatorInexact(inexact.to_string()),
                    ),
                }
            }
            if let Some((
                CppFunctionBody::OperatorCall {
                    call:
                        OperatorCall::Named {
                            signature: signature @ None,
                            ..
                        },
                    ..
                },
                _,
            )) = &mut synthetic_cpp
            {
                match &member_signature {
                    Ok(exact) => *signature = Some(Box::new(exact.clone())),
                    Err(inexact) => {
                        set_ignore_reason(ConvertErrorFromCpp::OperatorInexact(
                            inexact.to_string(),
                        ));
                    }
                }
            }
            // The pointer's type is this function's own, as converted here.
            if let Some((
                CppFunctionBody::Assignment {
                    signature: signature @ None,
                    ..
                },
                _,
            )) = &mut synthetic_cpp
            {
                match &member_pointer_signature {
                    // Refused already, with a reason of their own.
                    _ if fun.facts.object.explicit_object
                        || receiver_is_refused(fun.facts.object.is_volatile) => {}
                    Ok(exact) => *signature = Some(Box::new(exact.clone())),
                    Err(inexact) => set_ignore_reason(ConvertErrorFromCpp::AssignmentInexact(
                        inexact.to_string(),
                    )),
                }
            }
            if let Some((
                CppFunctionBody::InheritedOverloadCall {
                    signature: signature @ None,
                    ..
                },
                _,
            )) = &mut synthetic_cpp
            {
                match &member_pointer_signature {
                    Ok(exact) => *signature = Some(Box::new(exact.clone())),
                    Err(inexact) => set_ignore_reason(
                        ConvertErrorFromCpp::InheritedOverloadInexact(inexact.to_string()),
                    ),
                }
            }
            if let Some((
                CppFunctionBody::InstantiationMemberCall {
                    signature: signature @ None,
                    ..
                },
                _,
            )) = &mut synthetic_cpp
            {
                match instantiation_member_signature {
                    Some(Ok(exact)) => *signature = Some(Box::new(exact)),
                    Some(Err(inexact)) => {
                        set_ignore_reason(ConvertErrorFromCpp::InstantiationMemberInexact(inexact));
                    }
                    None => {}
                }
            }
            let (payload, cpp_function_kind) = match synthetic_cpp {
                Some((payload, cpp_function_kind)) => (payload, cpp_function_kind),
                None => match kind {
                    FnKind::Method {
                        ref impl_for,
                        method_kind: MethodKind::Constructor { .. },
                        ..
                    }
                    | FnKind::TraitMethod {
                        kind: TraitMethodKind::CopyConstructor | TraitMethodKind::MoveConstructor,
                        ref impl_for,
                        ..
                    } => (
                        CppFunctionBody::PlacementNew(ns.clone(), impl_for.get_final_ident()),
                        CppFunctionKind::Constructor,
                    ),
                    FnKind::TraitMethod {
                        kind: TraitMethodKind::Destructor,
                        ..
                    } => (CppFunctionBody::Destructor, CppFunctionKind::Function),
                    FnKind::Function if call_through_typed_pointer => (
                        CppFunctionBody::FunctionPointerCall(
                            ns.clone(),
                            underlying_cpp_function_name,
                        ),
                        CppFunctionKind::Function,
                    ),
                    // No receiver only where converting it failed, which
                    // has already refused the function.
                    FnKind::Method { .. } if call_through_typed_pointer => {
                        match param_details.iter().find_map(|pd| pd.self_type.clone()) {
                            Some((class, receiver_mutability)) => (
                                CppFunctionBody::MemberPointerCall {
                                    class,
                                    method: underlying_cpp_function_name,
                                    receiver_mutability,
                                },
                                CppFunctionKind::Method,
                            ),
                            None => (
                                CppFunctionBody::FunctionCall(
                                    ns.clone(),
                                    underlying_cpp_function_name,
                                ),
                                CppFunctionKind::Method,
                            ),
                        }
                    }
                    FnKind::Method {
                        ref impl_for,
                        method_kind: MethodKind::Static,
                        ..
                    } => (
                        CppFunctionBody::StaticMethodCall(
                            ns.clone(),
                            impl_for.get_final_ident(),
                            underlying_cpp_function_name,
                        ),
                        CppFunctionKind::Function,
                    ),
                    FnKind::Method { .. } => (
                        CppFunctionBody::FunctionCall(ns.clone(), underlying_cpp_function_name),
                        CppFunctionKind::Method,
                    ),
                    _ => (
                        CppFunctionBody::FunctionCall(ns.clone(), underlying_cpp_function_name),
                        CppFunctionKind::Function,
                    ),
                },
            };
            // Now modify the cxx::bridge entry we're going to make.
            if let Some(ref conversion) = ret_type_conversion {
                if conversion.populate_return_value() {
                    let new_ret_type = conversion.unconverted_rust_type();
                    ret_type = parse_quote!(
                        -> #new_ret_type
                    );
                }
            }

            // Amend parameters for the function which we're asking cxx to generate.
            params.clear();
            for pd in &param_details {
                let type_name = pd.conversion.converted_rust_type();
                let arg_name: syn::Pat = if pd.self_type.is_some() {
                    let receiver = make_ident(RECEIVER_ARG_NAME);
                    parse_quote!(#receiver)
                } else {
                    pd.name.clone().into()
                };
                params.push(parse_quote!(
                    #arg_name: #type_name
                ));
            }

            // Nothing reads this for a wrapper - see `CppFunction` - so it
            // holds the name bindgen gave the function, or, for a synthesized
            // function which has none, the wrapper's own bridge name.
            let original_cpp_name = cpp_original_name.cloned().map_or_else(
                || CppEffectiveName::from_cxxbridge_name(&cxxbridge_name.to_string()),
                |n| n.to_effective_name(),
            );

            Some(CppFunction {
                payload,
                wrapper_function_name: cxxbridge_name.clone(),
                original_cpp_name,
                return_conversion: ret_type_conversion.clone(),
                argument_conversion: param_details.iter().map(|d| d.conversion.clone()).collect(),
                kind: cpp_function_kind,
                pass_obs_field: PassObsField::No,
                qualification: None,
                // Our wrapper is a free function which calls the method on an
                // lvalue, so it never needs a ref-qualifier of its own - nor an
                // exception specification, which only an override is required
                // to repeat.
                ref_qualifier: CppRefQualifier::None,
                exception_specification: CppExceptionSpecification::None,
                is_virtual_override: false,
                calls_deprecated: fun.facts.attributes.is_deprecated(),
                internal_linkage: fun.facts.has_internal_linkage(),
                catches_exceptions: may_throw,
                returned_instantiation,
                calling_convention: fun.facts.calling_convention.clone(),
            })
        } else {
            None
        };

        let vis = fun.vis.clone();

        let any_param_needs_rust_conversion = param_details
            .iter()
            .any(|pd| pd.conversion.rust_work_needed());

        let rust_wrapper_needed = match kind {
            _ if any_param_needs_rust_conversion || return_needs_rust_conversion => true,
            FnKind::TraitMethod { .. } => true,
            // cxx has no `!`: the wrapper returns it after the bridge call.
            _ if returns_never(fun, &kind) => true,
            FnKind::Method { .. } => cxxbridge_name != rust_name,
            // A deprecated function needs a Rust item of its own to carry
            // `#[deprecated]`: the alternative is a `pub use` of the bridge
            // declaration, and the attribute on the declaration would warn at
            // that `use` - inside generated code, for every user, whether or
            // not anybody calls it, which is the complaint in the first place.
            // google/autocxx#1403.
            _ if fun.facts.attributes.is_deprecated() => true,
            // cxx reports a throw as its own error, which the wrapper converts
            // to `autocxx::Exception`.
            _ if may_throw => true,
            _ if self.force_wrapper_generation => true,
            FnKind::Function => false,
        };

        // Naming, part two.
        // Work out our final naming strategy.
        validate_ident_ok_for_cxx(&cxxbridge_name.to_string())
            .map_err(ConvertErrorFromCpp::InvalidIdent)
            .unwrap_or_else(&mut set_ignore_reason);
        let rust_name_ident = make_ident(&rust_name);
        let rust_rename_strategy = match kind {
            _ if rust_wrapper_needed => RustRenameStrategy::RenameUsingWrapperFunction,
            FnKind::Function if cxxbridge_name != rust_name => {
                RustRenameStrategy::RenameInOutputMod(rust_name_ident)
            }
            _ => RustRenameStrategy::None,
        };

        // Asked last, so that a `block_functions!` naming this one beats every
        // other reason recorded above. Whatever autocxx would have refused the
        // function for, "you asked for it to be gone" is the reason the reader
        // of the stub can do something about.
        if self.is_blocked_by_directive(&kind, &diagnostic_name, &directive_members) {
            set_ignore_reason(ConvertErrorFromCpp::FunctionBlocked);
        }

        let signature_check = if ignore_reason.is_ok() && externally_callable {
            self.signature_check(name, fun, &kind, &param_details, declared_return.as_ref())
        } else {
            None
        };

        let analysis = FnAnalysis {
            passes_specialization_by_value: std::mem::take(&mut self.specialization_by_value),
            passes_specialization_by_rvalue_reference: std::mem::take(
                &mut self.specialization_by_rvalue_reference,
            ),
            cxxbridge_name: cxxbridge_name.clone(),
            rust_name: rust_name.clone(),
            cpp_call_name: api_name_cpp_override,
            rust_rename_strategy,
            params,
            ret_conversion: ret_type_conversion,
            unsettled_reference_return,
            unbounded_reference_return,
            returns_reference,
            returns_const_value,
            kind,
            ret_type: ret_type.into(),
            param_details,
            requires_unsafe,
            vis: vis.into(),
            cpp_wrapper,
            deps,
            ignore_reason,
            externally_callable,
            rust_wrapper_needed,
            may_throw,
            named_throws_request,
            rename_doc,
            signature_check,
            member_signature: member_pointer_signature,
            callback_requests,
            using_static: self.using_declared_statics.get(&name.name).cloned(),
        };
        // For everything other than functions, the API name is immutable.
        // It would be nice to get to that point with functions, but at present
        // the API name is used in Rust codegen to generate "use" statements,
        // so we override it.
        let name = ApiName::new_with_cpp_name(ns, cxxbridge_name, cpp_original_name.cloned());
        (analysis, name)
    }

    fn error_context_for_method(&self, self_ty: &QualifiedName, rust_name: &str) -> ErrorContext {
        if self.is_generic_type(self_ty) {
            // A 'method' error context would end up in an
            //   impl A {
            //      fn error_thingy
            //   }
            // block. We can't impl A if it would need to be impl A<B>
            ErrorContext::new_for_item(make_ident(rust_name))
        } else {
            ErrorContext::new_for_method(self_ty.get_final_ident(), make_ident(rust_name))
        }
    }

    /// Applies a specific `force_rust_conversion` to the parameter at index
    /// `param_idx`. Modifies `param_details` and `params` in place.
    #[allow(clippy::too_many_arguments)] // it's true, but sticking with it for now
    fn reanalyze_parameter(
        &mut self,
        param_idx: usize,
        fun: &FuncToConvert,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        params: &mut Punctuated<FnArg, Comma>,
        param_details: &mut [ArgumentAnalysis],
        force_rust_conversion: Option<ForcedRustConversion>,
        sophistication: TypeConversionSophistication,
        construct_into_self: bool,
        is_move_constructor: bool,
    ) -> Result<(), ConvertErrorFromCpp> {
        self.convert_fn_arg(
            fun.inputs.iter().nth(param_idx).unwrap(),
            ns,
            diagnostic_name,
            fun.synthesized_this_type.as_ref(),
            false,
            is_move_constructor,
            force_rust_conversion,
            sophistication,
            construct_into_self,
            fun.function_type_params
                .get(param_idx)
                .and_then(Option::as_ref),
        )
        .map(|(new_arg, new_analysis)| {
            param_details[param_idx] = new_analysis;
            let mut params_before = params.clone().into_iter();
            let prefix = params_before
                .by_ref()
                .take(param_idx)
                .collect_vec()
                .into_iter();
            let suffix = params_before.skip(1);
            *params = prefix
                .chain(std::iter::once(new_arg))
                .chain(suffix)
                .collect();
        })
    }

    /// Reserve, in each namespace's overload tracker, the name every
    /// real function will ideally take, so that overload suffix
    /// generation cannot collide with a real name which happens to be
    /// processed later (google/autocxx#1316, e.g. overloads of
    /// `byteSwap` alongside a real `byteSwap2`). This mirrors the
    /// `ideal_rust_name` derivation in
    /// [`Self::analyze_foreign_fn_and_subclasses`]. Each name is reserved in
    /// the scope it is later assigned in, its class's methods or its
    /// namespace's free functions: a reservation anywhere else moves a
    /// suffix there by a number.
    fn reserve_ideal_names(&mut self, apis: &ApiVec<PodPhase>) {
        (self.operator_rust_names, self.withheld_operators) = Self::build_operator_rust_names(apis);
        for api in apis.iter() {
            if let Api::Function { name, fun, .. } = api {
                let bare = self.ideal_rust_name_of(name, fun);
                let ns = name.name.get_namespace().clone();
                // Methods reserve within their type's scope; free
                // functions within the namespace's function scope --
                // mirroring how names are later assigned, so a real
                // name on one type cannot perturb numbering on an
                // unrelated type.
                let scope = fun.self_ty.as_ref().map_or_else(
                    || Scope::Values(ns.clone()),
                    |ty| Scope::Members(ns.clone(), ty.get_final_item().to_string()),
                );
                let cpp_name = name
                    .cpp_name_if_present()
                    .map(CppOriginalName::for_validation);
                let kind = if fun.self_ty.is_some() || fun.synthetic_cpp.is_some() {
                    Kind::Method
                } else {
                    Kind::Function
                };
                let entry = Entry::from_cpp(kind, Phase::Functions, &bare, cpp_name);
                // A field accessor has no `self_ty` and is a method all the
                // same, so it reserves no free function's name. A setter
                // reserves among its class's methods. A getter reserves
                // nothing: a numbered overload of its class has taken a
                // getter's name since getters existed, and names users call
                // depend on it.
                // A namespace variable's getter takes the place of the
                // variable, whose name it goes by.
                if let Some((
                    CppFunctionBody::VariableRead {
                        name: CppVariable::Namespaced(_),
                        ..
                    }
                    | CppFunctionBody::VariableAddress(CppVariable::Namespaced(_)),
                    _,
                )) = &fun.synthetic_cpp
                {
                    self.names.release(&scope, &bare, Kind::Variable);
                }
                match &fun.synthetic_cpp {
                    Some((CppFunctionBody::FieldWrite(_), _)) => {
                        if let Some(class) = signature_check::receiver_class(fun) {
                            self.names.reserve(&Scope::members_of(&class), &bare, entry);
                        }
                        continue;
                    }
                    Some((CppFunctionBody::FieldRead(_), _)) => continue,
                    _ => {}
                }
                self.names.reserve(&scope, &bare, entry);
                let is_constructor =
                    matches!(fun.facts.method_kind, Some(CppMethodKind::Constructor));
                let requested = if is_constructor { "new" } else { bare.as_str() };
                let is_keyword_escape = !is_constructor
                    && name
                        .cpp_name_if_present()
                        .is_some_and(|cpp| validate_ident_ok_for_rust(cpp).is_err());
                let was_named_by_bindgen = fun.ident.to_string().ends_with('_')
                    && cpp_name.is_some_and(|cpp| cpp.ends_with('_'));
                // A free function is noted whether or not it has a C++ name
                // apart from its Rust one: a genuine `type_` has none, and
                // outranks the escape of `type`. A virtual method has no
                // `self_ty` and is noted on its receiver's class, for the
                // keyword rule alone.
                let noted = match (&fun.self_ty, signature_check::receiver_class(fun)) {
                    (Some(_), _) => cpp_name.is_some().then_some((scope, false)),
                    (None, Some(class)) => cpp_name
                        .is_some()
                        .then(|| (Scope::Members(ns, class.get_final_item().to_string()), true)),
                    (None, None) => Some((scope, false)),
                };
                if let Some((scope, keyword_rule_only)) = noted {
                    self.overloads.note_member(
                        &scope,
                        requested,
                        NotedMember {
                            was_named_by_bindgen: was_named_by_bindgen && !keyword_rule_only,
                            is_keyword_escape,
                            arity: fun.inputs.len(),
                            keyword_rule_only,
                        },
                    );
                }
            }
        }
        // An enumerator is an associated item of its enumeration's type,
        // which an operator's note on the enumeration must not be named as.
        for api in apis.iter() {
            if let Api::Enum { name, item } = api {
                let enumerators: Vec<String> = item
                    .enumerators()
                    .into_iter()
                    .chain(&item.aliases)
                    .map(ToString::to_string)
                    .collect();
                let scope = Scope::members_of(&name.name);
                for enumerator in enumerators {
                    let entry = Entry::from_cpp(
                        Kind::Variable,
                        Phase::Functions,
                        &enumerator,
                        Some(&enumerator),
                    );
                    self.names.give(&scope, &enumerator, entry);
                }
            }
        }
    }

    /// The name each conversion function, call operator and comparison
    /// operator asks for: one no other binding of its class would have had
    /// without it.
    ///
    /// A conversion function asks for the name [`conversion_names`] makes
    /// from its target type, a call operator for `call`, a comparison
    /// operator for the name of its comparison, `operator_eq` and the like,
    /// and where that is taken, the first numbered form of it which is free.
    /// Taken means a name one of the class's other members, or a member of
    /// one of its bases, gets: its requested name, or the numbered one the
    /// overload tracker hands an overload of it. Each operator gets a name of
    /// its own, so the tracker numbers none of them, and the operators are
    /// left out when the others are counted: a member C++ declared under a
    /// name keeps the name it had before autocxx bound any operator. An
    /// operator which is not public is no binding and asks for nothing here.
    ///
    /// The comparison operators a class declares as members are named before
    /// those declared outside it, which C++ may declare anywhere.
    ///
    /// A comparison operator whose own name is taken is withheld rather than
    /// numbered past the member holding it, which a reader would take for the
    /// operator: the second set returned holds those, each with a numbered
    /// name for its note.
    fn build_operator_rust_names(
        apis: &ApiVec<PodPhase>,
    ) -> (HashMap<QualifiedName, String>, HashSet<QualifiedName>) {
        let mut targets: HashMap<QualifiedName, Vec<(&QualifiedName, &str)>> = HashMap::new();
        let mut calls: HashMap<QualifiedName, Vec<&QualifiedName>> = HashMap::new();
        let mut comparisons: HashMap<QualifiedName, Vec<(&QualifiedName, &'static str, bool)>> =
            HashMap::new();
        // Each name the class's other members request, in declaration order.
        let mut requests: HashMap<QualifiedName, Vec<String>> = HashMap::new();
        let mut bases: HashMap<&QualifiedName, &HashSet<QualifiedName>> = HashMap::new();
        for api in apis.iter() {
            if let Api::Struct { name, analysis, .. } = api {
                bases.insert(&name.name, &analysis.bases);
            }
            let Api::Function { name, fun, .. } = api else {
                continue;
            };
            // From the receiver: bindgen generates no `impl` block entry for a
            // virtual method, which is where `self_ty` comes from.
            let Some(class) = signature_check::receiver_class(fun) else {
                continue;
            };
            let is_operator = fun.facts.conversion_target().is_some()
                || fun.facts.is_call_operator()
                || fun.facts.operator().is_some();
            if is_operator && !matches!(fun.facts.cpp_vis, CppVisibility::Public) {
                continue;
            }
            match (fun.facts.conversion_target(), fun.facts.operator()) {
                (Some(target), _) => targets
                    .entry(class)
                    .or_default()
                    .push((&name.name, target.written.as_str())),
                (None, _) if fun.facts.is_call_operator() => {
                    calls.entry(class).or_default().push(&name.name);
                }
                (None, Some(_)) => comparisons.entry(class).or_default().push((
                    &name.name,
                    operator_rust_stem(fun).unwrap_or_default(),
                    matches!(fun.provenance, Provenance::Bindgen),
                )),
                (None, None) => {
                    let requested =
                        if matches!(fun.facts.method_kind, Some(CppMethodKind::Constructor)) {
                            "new".to_string()
                        } else {
                            ideal_rust_name(fun.ident.to_string(), name.cpp_name_if_present())
                        };
                    requests.entry(class).or_default().push(requested);
                }
            }
        }
        // The names each class's own members get.
        let own: HashMap<&QualifiedName, HashSet<String>> = requests
            .iter()
            .map(|(class, requested)| (class, names_given_to(requested)))
            .collect();
        let taken = |class: &QualifiedName| -> HashSet<String> {
            let mut taken = HashSet::new();
            let mut pending = vec![class.clone()];
            let mut seen = HashSet::new();
            while let Some(class) = pending.pop() {
                if !seen.insert(class.clone()) {
                    continue;
                }
                if let Some(names) = own.get(&class) {
                    taken.extend(names.iter().cloned());
                }
                if let Some(bases) = bases.get(&class) {
                    pending.extend(bases.iter().cloned());
                }
            }
            taken
        };
        let mut names = HashMap::new();
        for (class, functions) in targets {
            let mut taken = OperatorNames::past(&taken(&class));
            let by_target =
                conversion_names::conversion_names(functions.iter().map(|(_, target)| *target));
            for (function, target) in functions {
                names.insert(function.clone(), taken.allocate(&by_target[target]));
            }
        }
        for (class, functions) in calls {
            let mut taken = OperatorNames::past(&taken(&class));
            for function in functions {
                names.insert(function.clone(), taken.allocate(CALL_OPERATOR_RUST_NAME));
            }
        }
        let mut withheld = HashSet::new();
        for (class, mut functions) in comparisons {
            let mut taken = OperatorNames::past(&taken(&class));
            // The members first, in declaration order, then the operators
            // declared outside the class.
            functions.sort_by_key(|(_, _, is_member)| !is_member);
            for (function, stem, _) in functions {
                if taken.member_holds(stem) {
                    withheld.insert(function.clone());
                }
                names.insert(function.clone(), taken.allocate(stem));
            }
        }
        (names, withheld)
    }

    /// The name a function asks for before the overload tracker numbers it:
    /// see [`ideal_rust_name`], and for a conversion function or a call
    /// operator [`Self::build_operator_rust_names`].
    fn ideal_rust_name_of(&self, name: &ApiName, fun: &FuncToConvert) -> String {
        match self.operator_rust_names.get(&name.name) {
            Some(operator_name)
                if fun.facts.conversion_target().is_some()
                    || fun.facts.is_call_operator()
                    || fun.facts.operator().is_some() =>
            {
                operator_name.clone()
            }
            // One imported from a base. One which is not public is no binding
            // and keeps bindgen's name, which no member asks for.
            None if !matches!(fun.facts.cpp_vis, CppVisibility::Public) => {
                ideal_rust_name(fun.ident.to_string(), name.cpp_name_if_present())
            }
            None if fun.facts.is_call_operator() => CALL_OPERATOR_RUST_NAME.to_string(),
            None => match (fun.facts.conversion_target(), fun.facts.operator()) {
                (Some(target), _) => conversion_names::conversion_names([target.written.as_str()])
                    .swap_remove(target.written.as_str())
                    .expect("a name for every target"),
                (None, Some(_)) => operator_rust_stem(fun).unwrap_or_default().to_string(),
                (None, None) => ideal_rust_name(fun.ident.to_string(), name.cpp_name_if_present()),
            },
            _ => ideal_rust_name(fun.ident.to_string(), name.cpp_name_if_present()),
        }
    }

    /// Record the key of every item analysis holds, `apis` and those it made,
    /// and no other.
    fn note_items<P: AnalysisPhase>(&mut self, apis: &ApiVec<P>) {
        self.names.forget_items();
        self.names.note_items(apis.iter(), Phase::Functions);
        self.names
            .note_items(self.extra_apis.iter(), Phase::Functions);
    }

    /// The key of a note filed in `ns`: `stem` or its first free numbered
    /// form.
    fn allocate_note_item(&mut self, ns: &Namespace, stem: &str) -> QualifiedName {
        self.names
            .allocate_item(ns, stem, Entry::generated(Kind::Note, Phase::Functions))
    }

    /// The Rust name for a method, and the declaration ordinal
    /// [`OverloadTracker`] reports alongside it. `cpp_declared_name` is what
    /// C++ calls the declaration, or `None` where there is no declaration -
    /// a synthesized function, or a note standing for a whole overload set -
    /// which must not shift any real declaration's count.
    fn get_overload_name(
        &mut self,
        ns: &Namespace,
        type_ident: &str,
        rust_name: String,
        cpp_declared_name: Option<&str>,
    ) -> (String, Option<usize>) {
        let scope = Scope::Members(ns.clone(), type_ident.to_string());
        self.overloads
            .get_name(self.names, &scope, rust_name, cpp_declared_name)
    }

    /// Determine if this synthetic function should actually result in the implementation
    /// of a trait, rather than a function/method.
    fn trait_creation_details_for_synthetic_function(
        &mut self,
        synthesis: Option<&TraitSynthesis>,
        ns: &Namespace,
        ideal_rust_name: &str,
        self_ty: Option<&QualifiedName>,
    ) -> Option<(FnKind, ErrorContext, String)> {
        synthesis.map(|synthesis| match synthesis {
            TraitSynthesis::Cast { to_type, mutable } => {
                let (rust_name, _) =
                    self.get_function_overload_name(ns, ideal_rust_name.to_string(), None);
                let from_type = self_ty.unwrap();
                let from_type_path = from_type.to_type_path();
                let to_type = to_type.to_type_path();
                let (trait_signature, ty, method_name) = match *mutable {
                    CastMutability::ConstToConst => (
                        parse_quote! {
                            ::core::convert::AsRef < #to_type >
                        },
                        Type::Path(from_type_path),
                        "as_ref",
                    ),
                    CastMutability::MutToConst => (
                        parse_quote! {
                            ::core::convert::AsRef < #to_type >
                        },
                        parse_quote! {
                            &'a mut ::core::pin::Pin < &'a mut #from_type_path >
                        },
                        "as_ref",
                    ),
                    CastMutability::MutToMut => (
                        parse_quote! {
                            autocxx::PinMut < #to_type >
                        },
                        parse_quote! {
                            ::core::pin::Pin < &'a mut #from_type_path >
                        },
                        "pin_mut",
                    ),
                };
                let method_name = make_ident(method_name);
                (
                    FnKind::TraitMethod {
                        kind: TraitMethodKind::Cast,
                        impl_for: from_type.clone(),
                        details: Box::new(TraitMethodDetails {
                            trt: TraitImplSignature {
                                ty: ty.into(),
                                trait_signature,
                                unsafety: None,
                            },
                            avoid_self: false,
                            method_name,
                            parameter_reordering: None,
                        }),
                    },
                    ErrorContext::new_for_item(make_ident(&rust_name)),
                    rust_name,
                )
            }
            TraitSynthesis::AllocUninitialized(ty) => self.generate_alloc_or_deallocate(
                ideal_rust_name,
                ty,
                "allocate_uninitialized_cpp_storage",
                TraitMethodKind::Alloc,
            ),
            TraitSynthesis::FreeUninitialized(ty) => self.generate_alloc_or_deallocate(
                ideal_rust_name,
                ty,
                "free_uninitialized_cpp_storage",
                TraitMethodKind::Dealloc,
            ),
        })
    }

    /// The two halves of the `unsafe impl MakeCppStorage`, which promise that
    /// the block one hands out is aligned for `T` and that the other frees it
    /// through the allocator which produced it. Both rest entirely on the C++
    /// they call: `autocxx_new_appropriately`/`autocxx_delete_appropriately`,
    /// in `codegen_cpp::new_and_delete_prelude`. `moveit` turns the returned
    /// pointer straight into a `&mut MaybeUninit<T>`, so an under-aligned
    /// block is undefined behaviour on the Rust side and not only in C++.
    fn generate_alloc_or_deallocate(
        &mut self,
        ideal_rust_name: &str,
        ty: &QualifiedName,
        method_name: &str,
        kind: TraitMethodKind,
    ) -> (FnKind, ErrorContext, String) {
        let (rust_name, _) =
            self.get_function_overload_name(ty.get_namespace(), ideal_rust_name.to_string(), None);
        let typ = ty.to_type_path();
        (
            FnKind::TraitMethod {
                impl_for: ty.clone(),
                details: Box::new(TraitMethodDetails {
                    trt: TraitImplSignature {
                        ty: Type::Path(typ).into(),
                        trait_signature: parse_quote! { autocxx::moveit::MakeCppStorage },
                        unsafety: Some(parse_quote! { unsafe }),
                    },
                    avoid_self: false,
                    method_name: make_ident(method_name),
                    parameter_reordering: None,
                }),
                kind,
            },
            ErrorContext::new_for_item(make_ident(&rust_name)),
            rust_name,
        )
    }

    /// The Rust name for a free function, and the declaration ordinal
    /// [`OverloadTracker`] reports alongside it. `cpp_declared_name` as on
    /// [`FnAnalyzer::get_overload_name`].
    fn get_function_overload_name(
        &mut self,
        ns: &Namespace,
        ideal_rust_name: String,
        cpp_declared_name: Option<&str>,
    ) -> (String, Option<usize>) {
        self.overloads.get_name(
            self.names,
            &Scope::Values(ns.clone()),
            ideal_rust_name,
            cpp_declared_name,
        )
    }

    fn subclasses_by_superclass(&self, sup: &QualifiedName) -> impl Iterator<Item = SubclassName> {
        self.subclasses_by_superclass
            .get(sup)
            .map_or_else(|| Vec::new().into_iter(), |subs| subs.clone().into_iter())
    }

    #[allow(clippy::too_many_arguments)] // currently reasonably clear
    fn convert_fn_arg(
        &mut self,
        arg: &FnArg,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        virtual_this: Option<&QualifiedName>,
        treat_this_as_reference: bool,
        is_move_constructor: bool,
        force_rust_conversion: Option<ForcedRustConversion>,
        sophistication: TypeConversionSophistication,
        construct_into_self: bool,
        function_type: Option<&ParamSignature>,
    ) -> Result<(FnArg, ArgumentAnalysis), ConvertErrorFromCpp> {
        if let Some(function_type) =
            function_type.filter(|f| f.signature.pointer.is_some() && f.passing == Passing::Value)
        {
            return self.convert_function_pointer_arg(arg, ns, function_type);
        }
        if let Some(function_type) = function_type.filter(|f| {
            f.signature.is_closure_target()
                && matches!(f.passing, Passing::Value | Passing::ConstReference)
        }) {
            if function_type.function_value {
                return self.convert_function_value_arg(
                    arg,
                    ns,
                    diagnostic_name,
                    virtual_this,
                    sophistication,
                    function_type,
                );
            }
            // A parameter bound some other way before keeps that binding: a
            // `const` reference to a typedef of a `std::function` is one,
            // as a reference to an opaque type, which is now that function
            // value type. One naming `std::function` itself is not, being
            // refused with that type, nor is such a typedef by value, which
            // is a closure as it was before the typedef could be owned.
            let by_value = function_type.passing == Passing::Value;
            return match self.convert_fn_arg(
                arg,
                ns,
                diagnostic_name,
                virtual_this,
                treat_this_as_reference,
                is_move_constructor,
                force_rust_conversion,
                sophistication,
                construct_into_self,
                None,
            ) {
                Ok(converted)
                    if !converted.1.deps.iter().any(|dep| {
                        is_std_function(dep)
                            || (by_value && self.function_value_types.contains_key(dep))
                    }) =>
                {
                    Ok(converted)
                }
                _ => self.convert_closure_arg(arg, ns, function_type),
            };
        }
        Ok(match &arg.0 {
            syn::FnArg::Typed(pt) => {
                let mut pt = pt.clone();
                let mut self_type = None;
                let old_pat = *pt.pat;
                let mut is_placement_return_destination = false;
                let (new_pat, ty_to_convert) = match old_pat {
                    syn::Pat::Ident(mut pp) if pp.ident == "this" => {
                        let this_type = match pt.ty.as_ref() {
                            Type::Ptr(TypePtr {
                                elem, mutability, ..
                            }) => match elem.as_ref() {
                                // bindgen could not name the type this method
                                // belongs to and put an opaque blob of the
                                // right size and alignment in its place. A
                                // class with a non-type template parameter is
                                // one way to arrive here: bindgen tracks only
                                // type parameters, so it generates the methods
                                // and then has no name to write for the
                                // receiver.
                                //
                                // There is no receiver to be had from a blob.
                                // What it is spelled with in Rust - `u8` for a
                                // one-byte class - names no C++ type, so
                                // reading a name out of it would say the
                                // method belongs to `u8`, and everything
                                // derived from that name (the impl block, the
                                // overload name, the dependencies) would be
                                // worked out from a fiction. Converting the
                                // `this` parameter refuses the blob a moment
                                // later, which is what saves us today; say it
                                // here, where the pretense would start.
                                Type::Path(typ) => {
                                    if let Some(blob) = unwrap_has_opaque(typ) {
                                        Err(ConvertErrorFromCpp::BindgenOpaqueBlob(
                                            blob.to_token_stream().to_string(),
                                        ))
                                    } else {
                                        let receiver_mutability =
                                            if receiver_cell(!ptr_is_mut(mutability), false)
                                                == Decision::Bind(RustForm::SharedReceiver)
                                            {
                                                ReceiverMutability::Const
                                            } else {
                                                ReceiverMutability::Mutable
                                            };

                                        let this_type = if let Some(virtual_this) = virtual_this {
                                            let this_type_path = virtual_this.to_type_path();
                                            pt.ty = Box::new(parse_quote! {
                                                * #mutability #this_type_path
                                            });
                                            virtual_this.clone()
                                        } else {
                                            QualifiedName::from_type_path(typ)
                                        };
                                        Ok((this_type, receiver_mutability))
                                    }
                                }
                                _ => Err(ConvertErrorFromCpp::UnexpectedThisType(
                                    diagnostic_name.clone(),
                                )),
                            },
                            _ => Err(ConvertErrorFromCpp::UnexpectedThisType(
                                diagnostic_name.clone(),
                            )),
                        }?;
                        self_type = Some(this_type);
                        is_placement_return_destination = construct_into_self;
                        if treat_this_as_reference {
                            pp.ident = Ident::new("self", pp.ident.span());
                            let pt_ty = pt.ty.as_ref();
                            (
                                syn::Pat::Ident(pp),
                                Box::new(
                                    syn::parse_quote! { __bindgen_marker_Reference < #pt_ty >},
                                ),
                            )
                        } else {
                            (syn::Pat::Ident(pp), pt.ty)
                        }
                    }
                    syn::Pat::Ident(pp) => {
                        validate_ident_ok_for_cxx(&pp.ident.to_string())
                            .map_err(ConvertErrorFromCpp::InvalidIdent)?;
                        (syn::Pat::Ident(pp), pt.ty)
                    }
                    _ => (old_pat, pt.ty),
                };

                let is_placement_return_destination = is_placement_return_destination
                    || matches!(
                        force_rust_conversion,
                        Some(ForcedRustConversion::Pointer(
                            PointerRustConversion::FromPlacementParamToNewReturn
                        ))
                    );
                let annotated_type = self.convert_boxed_type(ty_to_convert, ns)?;
                let conversion = self.argument_conversion_details(
                    &annotated_type,
                    is_move_constructor,
                    force_rust_conversion,
                    sophistication,
                    self_type.is_some(),
                    is_placement_return_destination,
                )?;
                let passing = ParamPassing::new(&annotated_type);
                let cpp_spelling = self.type_converter.parameter_spelling(&annotated_type);
                let declared_cpp = TypeConverter::declared_cpp_type(&annotated_type);
                let declared = signature_check::declared_type(&annotated_type, |name| {
                    self.type_converter.is_canonical_specialization(name)
                });
                let exposes_raw_pointer = annotated_type.exposes_raw_pointer_to_cpp();
                // Conversion refused one beneath a mutable level, so what is
                // left is beneath `const` ones, for the wrapper's call to add.
                let has_buried_volatile = cv_policy::decide(
                    CvPosition::BuriedPointee {
                        mutable_above: false,
                    },
                    CvShape::new(
                        false,
                        annotated_type.unwritten_volatile()
                            == type_converter::UnwrittenVolatile::Deeper,
                        Object::Any,
                    ),
                ) == Decision::Bind(RustForm::QualifiedByCpp);
                // A subclass's reference to a smart pointer the method takes by
                // rvalue reference is not the pointer the type converter made
                // of the `&&`.
                let new_ty = if matches!(
                    conversion,
                    TypeConversionPolicy::Whole {
                        cpp: WholeCppConversion::RValueReferenceThroughReference { .. },
                        ..
                    }
                ) {
                    Box::new(conversion.cxxbridge_type())
                } else {
                    annotated_type.ty
                };
                pt.pat = Box::new(new_pat.clone());
                pt.ty = new_ty;
                let requires_unsafe = if exposes_raw_pointer && !is_placement_return_destination {
                    UnsafetyNeeded::Always
                } else if conversion.bridge_unsafe_needed() || is_placement_return_destination {
                    UnsafetyNeeded::JustBridge
                } else {
                    UnsafetyNeeded::None
                };
                (
                    syn::FnArg::Typed(pt).into(),
                    ArgumentAnalysis {
                        self_type,
                        name: new_pat.into(),
                        conversion,
                        has_lifetime: matches!(
                            annotated_type.kind,
                            type_converter::TypeKind::Reference
                                | type_converter::TypeKind::MutableReference
                        ),
                        is_mutable_reference: matches!(
                            annotated_type.kind,
                            type_converter::TypeKind::MutableReference
                        ),
                        // Settled once the whole signature is known; see
                        // `resolve_borrow_source`.
                        is_borrow_source: false,
                        deps: annotated_type.types_encountered,
                        requires_unsafe,
                        is_placement_return_destination,
                        has_buried_volatile,
                        passing,
                        cpp_spelling,
                        declared_cpp,
                        declared,
                        copied_class: None,
                    },
                )
            }
            syn::FnArg::Receiver(_) => {
                panic!("Did not expect FnArg::Receiver to be generated by bindgen")
            }
        })
    }

    /// A comparison operator's parameter taking a class by value, converted
    /// as a `const` reference to it instead, so that the binding takes its
    /// operands as one taking them by reference does and C++ copies the
    /// argument into the parameter. What C++ declares - the by-value type a
    /// call through a pointer of the operator's own type spells, and how
    /// overloads are told apart - is kept from `converted`. Any other
    /// parameter is `converted` as it is.
    fn copied_comparison_operand(
        &mut self,
        arg: &FnArg,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        sophistication: TypeConversionSophistication,
        converted: (FnArg, ArgumentAnalysis),
    ) -> Result<(FnArg, ArgumentAnalysis), ConvertErrorFromCpp> {
        let class = match &converted.1 {
            ArgumentAnalysis {
                self_type: None,
                conversion:
                    TypeConversionPolicy::Whole {
                        ty: crate::minisyn::Type(Type::Path(class)),
                        cpp:
                            WholeCppConversion::Move
                            | WholeCppConversion::MoveOrCopy
                            | WholeCppConversion::FromUniquePtrToValue
                            | WholeCppConversion::FromPtrToValue,
                        ..
                    },
                ..
            } => QualifiedName::from_type_path(class),
            _ => return Ok(converted),
        };
        let syn::FnArg::Typed(pt) = &arg.0 else {
            return Ok(converted);
        };
        let ty = &pt.ty;
        let mut by_reference = pt.clone();
        by_reference.ty = parse_quote! { __bindgen_marker_Reference<*const #ty> };
        let (arg, mut analysis) = self.convert_fn_arg(
            &syn::FnArg::Typed(by_reference).into(),
            ns,
            diagnostic_name,
            None,
            true,
            false,
            None,
            sophistication,
            false,
            None,
        )?;
        let (_, declared) = converted;
        analysis.passing = declared.passing;
        analysis.cpp_spelling = declared.cpp_spelling;
        analysis.declared_cpp = declared.declared_cpp;
        analysis.declared = declared.declared;
        analysis.copied_class = Some(class);
        Ok((arg, analysis))
    }

    /// The holder of the closures of signature `key`, one per signature. Its
    /// name carries the configuration hash, which no C++ name may, and the
    /// index keeps it off every other item all the same.
    fn closure_holder(&mut self, key: &str) -> String {
        if let Some(holder) = self.closure_holders.get(key) {
            return holder.clone();
        }
        let stem = generated_names::closure_holder(self.config, self.closure_holders.len());
        let holder = self.names.allocate(
            &Scope::Items(Namespace::new()),
            &stem,
            Entry::generated(Kind::Holder, Phase::Functions),
        );
        // Never numbered, so it needs no note: C++ names of this form are
        // refused, and nothing else autocxx names takes the form.
        debug_assert_eq!(holder, stem, "a closure holder's name was taken");
        self.closure_holders.insert(key.to_string(), holder.clone());
        holder
    }

    /// A `std::function` parameter, by value or by `const` reference, which
    /// Rust passes a closure: see [`ClosureGlue`]. Every other way of taking
    /// one, and every other template over a function type, is converted as
    /// it always was and refused there.
    fn convert_closure_arg(
        &mut self,
        arg: &FnArg,
        ns: &Namespace,
        function_type: &ParamSignature,
    ) -> Result<(FnArg, ArgumentAnalysis), ConvertErrorFromCpp> {
        let syn::FnArg::Typed(pt) = &arg.0 else {
            panic!("Did not expect FnArg::Receiver to be generated by bindgen")
        };
        let mut pt = pt.clone();
        if let syn::Pat::Ident(pp) = &*pt.pat {
            validate_ident_ok_for_cxx(&pp.ident.to_string())
                .map_err(ConvertErrorFromCpp::InvalidIdent)?;
        }
        // References reach Rust under this policy as `CppRef`s, which carry no
        // lifetime: one handed to a closure could be kept past the call.
        if matches!(
            self.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        ) {
            return Err(ConvertErrorFromCpp::ClosureUnderWrappedReferences);
        }
        let ConvertedSignature {
            params,
            ret,
            cpp,
            deps,
            key,
            identity: _,
            declared: _,
        } = self.convert_signature(
            &function_type.signature,
            ns,
            ConvertErrorFromCpp::UnsupportedClosureSignature,
        )?;
        if let Some(internal) = deps
            .iter()
            .find(|dep| self.parse_callback_results.has_internal_linkage(dep))
        {
            return Err(ConvertErrorFromCpp::ClosureNamesInternalType(
                internal.clone(),
            ));
        }
        let holder = self.closure_holder(&key);
        let glue = ClosureGlue {
            holder,
            params,
            ret,
        };
        let requires_unsafe = closure_unsafety(&glue);
        let conversion = TypeConversionPolicy::closure(glue);
        let cpp_spelling = cpp.map(|function| match function_type.passing {
            Passing::ConstReference => format!("const {function}&"),
            _ => function,
        });
        let name: crate::minisyn::Pat = (*pt.pat).clone().into();
        pt.ty = Box::new(conversion.cxxbridge_type());
        Ok((
            syn::FnArg::Typed(pt).into(),
            ArgumentAnalysis {
                self_type: None,
                name,
                conversion,
                has_lifetime: false,
                is_mutable_reference: false,
                is_borrow_source: false,
                deps,
                requires_unsafe,
                is_placement_return_destination: false,
                has_buried_volatile: false,
                passing: ParamPassing::Other(format!("closure {key}")),
                cpp_spelling,
                declared: None,
                // No type C++ declares names the bridge's `Box` of a closure.
                declared_cpp: None,
                copied_class: None,
            },
        ))
    }

    /// A pointer to a function taken by value. The entry point named after
    /// the function takes a Rust function or a closure capturing nothing,
    /// whose trampoline C++ is handed; the second, `_fn`, entry point takes
    /// the `Option<unsafe extern "C" fn(..)>` C++'s type is in Rust and is
    /// always `unsafe`: that the signature matches says nothing of what the
    /// function does with any argument, on any thread, at any later time C++
    /// calls it. The bridge carries either as a `void*`, which the C++
    /// wrapper casts to the exact type the parameter declares. The signature
    /// is checked by the rules a closure passed as a `std::function` is.
    fn convert_function_pointer_arg(
        &mut self,
        arg: &FnArg,
        ns: &Namespace,
        function_type: &ParamSignature,
    ) -> Result<(FnArg, ArgumentAnalysis), ConvertErrorFromCpp> {
        let syn::FnArg::Typed(pt) = &arg.0 else {
            panic!("Did not expect FnArg::Receiver to be generated by bindgen")
        };
        let mut pt = pt.clone();
        if let syn::Pat::Ident(pp) = &*pt.pat {
            validate_ident_ok_for_cxx(&pp.ident.to_string())
                .map_err(ConvertErrorFromCpp::InvalidIdent)?;
        }
        let signature = &function_type.signature;
        let pointer = signature
            .pointer
            .as_ref()
            .expect("a function pointer parameter has the pointer marker's facts");
        match pointer.kind {
            FunctionPointerKind::Pointer => {}
            FunctionPointerKind::Reference | FunctionPointerKind::RValueReference => {
                return Err(ConvertErrorFromCpp::FunctionReferenceParameter(
                    pointer.written.clone(),
                ))
            }
            FunctionPointerKind::MemberPointer => {
                return Err(ConvertErrorFromCpp::MemberFunctionPointer(
                    pointer.written.clone(),
                ))
            }
        }
        if !function_type.function_value {
            if let SignatureShape::Supported { params, .. } = &signature.shape {
                if let Some(index) = params
                    .iter()
                    .position(|p| p.kind == SignatureTypeKind::MutableReference)
                {
                    return Err(ConvertErrorFromCpp::FunctionPointerRawOnly(
                        UnsupportedSignature::MutableReferenceParameter(index).to_string(),
                    ));
                }
            }
        }
        let ConvertedSignature {
            params,
            ret,
            mut deps,
            key,
            ..
        } = self
            .convert_signature(
                signature,
                ns,
                ConvertErrorFromCpp::UnsupportedFunctionPointerSignature,
            )
            .map_err(|err| self.in_accessed_variable(err, &pointer.written))?;
        let cpp = pointer.cpp_type()?;
        let carrier = self.convert_boxed_type(parse_quote! { *mut ::std::os::raw::c_void }, ns)?;
        deps.extend(carrier.types_encountered.iter().cloned());
        let carrier = *carrier.ty;
        if let Some(adapter) = self.function_pointer_adapter(signature, ns) {
            deps.insert(adapter);
        }
        let (conversion, requires_unsafe) = if function_type.function_value {
            let (raw, function) = self.raw_function_pointer_type(signature, ns)?;
            (
                if function_type.non_null {
                    TypeConversionPolicy::non_null_function_pointer(
                        carrier,
                        function,
                        ClangSpelling::new(cpp.clone()),
                    )
                } else {
                    TypeConversionPolicy::raw_function_pointer(
                        carrier,
                        raw,
                        ClangSpelling::new(cpp.clone()),
                    )
                },
                UnsafetyNeeded::Always,
            )
        } else {
            let holder = self.closure_holder(&key);
            let glue = ClosureGlue {
                holder,
                params,
                ret,
            };
            // The bridge's pointer parameter makes its declaration `unsafe`.
            let requires_unsafe = match closure_unsafety(&glue) {
                UnsafetyNeeded::None => UnsafetyNeeded::JustBridge,
                other => other,
            };
            (
                TypeConversionPolicy::stateless_closure(
                    carrier,
                    glue,
                    ClangSpelling::new(cpp.clone()),
                ),
                requires_unsafe,
            )
        };
        let name: crate::minisyn::Pat = (*pt.pat).clone().into();
        pt.ty = Box::new(conversion.cxxbridge_type());
        Ok((
            syn::FnArg::Typed(pt).into(),
            ArgumentAnalysis {
                self_type: None,
                name,
                conversion,
                has_lifetime: false,
                is_mutable_reference: false,
                is_borrow_source: false,
                deps,
                requires_unsafe,
                is_placement_return_destination: false,
                has_buried_volatile: false,
                passing: ParamPassing::Other(format!("function pointer {cpp}")),
                cpp_spelling: Some(pointer.written.clone()),
                declared: None,
                declared_cpp: Some(DeclaredCppType::Spelled(ClangSpelling::new(cpp))),
                copied_class: None,
            },
        ))
    }

    /// The function value type of a function pointer's signature, which
    /// gets `from_function_pointer` to make one of a pointer: `None` where
    /// the signature is beyond what a function value can be called with,
    /// or a part has a `__restrict` beneath its top level, which the C++ of
    /// the function value, written from the Rust signature, does not.
    fn function_pointer_adapter(
        &mut self,
        signature: &FunctionSignature,
        ns: &Namespace,
    ) -> Option<QualifiedName> {
        if !signature.is_function_pointer() || signature.has_buried_restrict() {
            return None;
        }
        let SignatureShape::Supported { params, .. } = &signature.shape else {
            return None;
        };
        if params
            .iter()
            .any(|p| p.kind == SignatureTypeKind::MutableReference)
        {
            return None;
        }
        let name = self.function_value_type(signature, ns).ok()?;
        self.function_pointer_adapters
            .entry(name.clone())
            .or_insert_with(|| signature.clone());
        Some(name)
    }

    /// `Option<unsafe extern "C" fn(..) -> R>` for a function pointer's
    /// signature, as a struct field holding one shows it, and the function
    /// type inside it: each scalar as bindgen wrote it, each class or enum by
    /// the name these bindings give it. The signature has been checked
    /// already.
    fn raw_function_pointer_type(
        &mut self,
        signature: &FunctionSignature,
        ns: &Namespace,
    ) -> Result<(Type, Type), ConvertErrorFromCpp> {
        let SignatureShape::Supported { params, ret } = &signature.shape else {
            unreachable!("an unsupported signature is refused before this")
        };
        let params = params
            .iter()
            .map(|param| self.raw_signature_part(&param.ty, ns))
            .collect::<Result<Vec<_>, _>>()?;
        let ret = match ret {
            Some(ret) => {
                let ret = self.raw_signature_part(&ret.ty, ns)?;
                Some(quote! { -> #ret })
            }
            None => None,
        };
        let function: Type = parse_quote! { unsafe extern "C" fn(#(#params),*) #ret };
        Ok((parse_quote! { ::core::option::Option<#function> }, function))
    }

    /// A pointer to a function returned by value, which reaches Rust as the
    /// `Option<unsafe extern "C" fn(..)>` C++'s type is in Rust, `None` for
    /// null. Calling it is the caller's `unsafe` call. The signature is
    /// checked as a parameter's is.
    fn convert_function_pointer_return(
        &mut self,
        function_type: &ParamSignature,
        arrow: syn::token::RArrow,
        ns: &Namespace,
    ) -> Result<ReturnTypeAnalysis, ConvertErrorFromCpp> {
        let signature = &function_type.signature;
        let pointer = signature
            .pointer
            .as_ref()
            .expect("a function pointer return has the pointer marker's facts");
        match pointer.kind {
            FunctionPointerKind::Pointer => {}
            FunctionPointerKind::Reference | FunctionPointerKind::RValueReference => {
                return Err(ConvertErrorFromCpp::FunctionReferenceReturn(
                    pointer.written.clone(),
                ))
            }
            FunctionPointerKind::MemberPointer => {
                return Err(ConvertErrorFromCpp::MemberFunctionPointer(
                    pointer.written.clone(),
                ))
            }
        }
        let ConvertedSignature { mut deps, .. } = self
            .convert_signature(
                signature,
                ns,
                ConvertErrorFromCpp::UnsupportedFunctionPointerReturnSignature,
            )
            .map_err(|err| self.in_accessed_variable(err, &pointer.written))?;
        let cpp = pointer.cpp_type()?;
        let carrier = self.convert_boxed_type(parse_quote! { *mut ::std::os::raw::c_void }, ns)?;
        deps.extend(carrier.types_encountered.iter().cloned());
        let carrier = *carrier.ty;
        if let Some(adapter) = self.function_pointer_adapter(signature, ns) {
            deps.insert(adapter);
        }
        let (raw, function) = self.raw_function_pointer_type(signature, ns)?;
        Ok(ReturnTypeAnalysis {
            rt: ReturnType::Type(arrow, Box::new(carrier.clone())),
            conversion: Some(TypeConversionPolicy::function_pointer_return(
                carrier,
                raw,
                function,
                ClangSpelling::new(cpp.clone()),
            )),
            deps,
            declared_cpp: Some(DeclaredCppType::Spelled(ClangSpelling::new(cpp))),
            ..Default::default()
        })
    }

    /// A refusal of a function pointer's signature restated as one of the
    /// variable holding it, where the function being analyzed is that
    /// variable's accessor.
    fn in_accessed_variable(&self, err: ConvertErrorFromCpp, written: &str) -> ConvertErrorFromCpp {
        match (&self.accessed_variable, err) {
            (
                Some(variable),
                ConvertErrorFromCpp::UnsupportedFunctionPointerSignature(reason)
                | ConvertErrorFromCpp::UnsupportedFunctionPointerReturnSignature(reason),
            ) => ConvertErrorFromCpp::UnsupportedFunctionPointerVariable {
                variable: variable.to_cpp_name(),
                written: written.to_string(),
                reason,
            },
            (_, err) => err,
        }
    }

    /// One part of [`Self::raw_function_pointer_type`].
    fn raw_signature_part(
        &mut self,
        ty: &Type,
        ns: &Namespace,
    ) -> Result<Type, ConvertErrorFromCpp> {
        if is_signature_scalar(ty) {
            return Ok(ty.clone());
        }
        // A reference is a raw pointer at the ABI, and C++ decides what it
        // may alias and how long it lives.
        if let Type::Path(typ) = ty {
            if let Some(last) = typ.path.segments.last() {
                if last.ident == "__bindgen_marker_Reference" {
                    if let syn::PathArguments::AngleBracketed(args) = &last.arguments {
                        if let Some(syn::GenericArgument::Type(Type::Ptr(ptr))) = args.args.first()
                        {
                            return self.raw_signature_part(&Type::Ptr(ptr.clone()), ns);
                        }
                    }
                }
            }
        }
        match ty {
            Type::Ptr(ptr) => {
                let pointee = match &*ptr.elem {
                    Type::Path(typ) => unwrap_const(typ).unwrap_or(&ptr.elem),
                    other => other,
                };
                let pointee = if is_c_void(pointee) {
                    pointee.clone()
                } else {
                    self.raw_signature_part(pointee, ns)?
                };
                Ok(Type::Ptr(TypePtr {
                    elem: Box::new(pointee),
                    ..ptr.clone()
                }))
            }
            _ => Ok(*self.convert_boxed_type(Box::new(ty.clone()), ns)?.ty),
        }
    }

    /// The parameter of a function's second entry point which a closure
    /// parameter becomes: a reference to the function value C++ made, which
    /// the C++ side copies where the function takes its `std::function` by
    /// value. See [`Self::add_function_value_entry_points`].
    fn convert_function_value_arg(
        &mut self,
        arg: &FnArg,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        virtual_this: Option<&QualifiedName>,
        sophistication: TypeConversionSophistication,
        function_type: &ParamSignature,
    ) -> Result<(FnArg, ArgumentAnalysis), ConvertErrorFromCpp> {
        let syn::FnArg::Typed(pt) = &arg.0 else {
            panic!("Did not expect FnArg::Receiver to be generated by bindgen")
        };
        let function_value = self.function_value_type(&function_type.signature, ns)?;
        let path = function_value.to_type_path();
        let mut pt = pt.clone();
        pt.ty = parse_quote! { __bindgen_marker_Reference<*const #path> };
        let arg: FnArg = syn::FnArg::Typed(pt).into();
        let (arg, mut analysis) = self.convert_fn_arg(
            &arg,
            ns,
            diagnostic_name,
            virtual_this,
            true,
            false,
            None,
            sophistication,
            false,
            None,
        )?;
        // C++ declares a `std::function`, which this reference is not.
        analysis.declared = None;
        analysis.declared_cpp = None;
        Ok((arg, analysis))
    }

    /// A `std::function` signature as Rust sees it. A refusal says why in
    /// the words `refuse` makes into an error. The same rules hold for a
    /// closure passed as one and for a function value C++ made: each
    /// argument and return value crosses between the two languages.
    fn convert_signature(
        &mut self,
        signature: &FunctionSignature,
        ns: &Namespace,
        refuse: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<ConvertedSignature, ConvertErrorFromCpp> {
        let (params, ret) = match &signature.shape {
            SignatureShape::Supported { params, ret } => (params, ret),
            SignatureShape::Unsupported(reason) => return Err(refuse(reason.to_string())),
        };
        let mut deps = HashSet::new();
        let mut spellings = Vec::new();
        let mut declared_params = Vec::new();
        let mut declared_ret = None;
        let mut converted_params = Vec::new();
        for (index, param) in params.iter().enumerate() {
            // Its markers are resolved only where the bindgen mod uses them.
            if param
                .ty
                .to_token_stream()
                .to_string()
                .contains("__bindgen_marker_Specialization")
            {
                return Err(refuse(format!(
                    "parameter {} names a class template specialization",
                    index + 1
                )));
            }
            if matches!(
                param.kind,
                SignatureTypeKind::ConstReference | SignatureTypeKind::MutableReference
            ) {
                self.check_closure_referent(&param.ty, index, refuse)?;
            }
            // Only a function pointer's raw form takes one, as the raw
            // pointer it is at the ABI.
            if param.kind == SignatureTypeKind::MutableReference {
                let Some(referent) = closure_referent(&param.ty) else {
                    return Err(refuse(format!(
                        "parameter {} has an unsupported type",
                        index + 1
                    )));
                };
                let annotated =
                    self.convert_boxed_type(Box::new(parse_quote! { *mut #referent }), ns)?;
                if self.closure_loses_volatile(&annotated, signature.is_function_pointer()) {
                    return Err(refuse(
                        UnsupportedSignature::VolatileParameter(index).to_string(),
                    ));
                }
                deps.extend(annotated.types_encountered.iter().cloned());
                spellings.push(None);
                converted_params.push((*annotated.ty).clone().into());
                continue;
            }
            if param.kind == SignatureTypeKind::Named
                && !self.is_enum_holding_every_value(&param.ty)
            {
                return Err(refuse(
                    UnsupportedSignature::ClassByValueParameter(index).to_string(),
                ));
            }
            let annotated = self.convert_boxed_type(Box::new(param.ty.clone()), ns)?;
            if self.closure_loses_volatile(&annotated, signature.is_function_pointer()) {
                return Err(refuse(
                    UnsupportedSignature::VolatileParameter(index).to_string(),
                ));
            }
            let fits = match (param.kind, annotated.ty.as_ref()) {
                (SignatureTypeKind::Scalar | SignatureTypeKind::Named, Type::Path(_))
                | (SignatureTypeKind::Pointer, Type::Ptr(_)) => true,
                (SignatureTypeKind::ConstReference, Type::Reference(r)) => r.mutability.is_none(),
                _ => false,
            };
            if !fits {
                return Err(refuse(format!(
                    "parameter {} has an unsupported type",
                    index + 1
                )));
            }
            spellings.push(self.type_converter.parameter_spelling(&annotated));
            declared_params.push(TypeConverter::declared_cpp_type(&annotated));
            deps.extend(annotated.types_encountered.iter().cloned());
            converted_params.push((*annotated.ty).clone().into());
        }
        let converted_ret = match ret {
            None => None,
            Some(ret) => {
                if ret.kind == SignatureTypeKind::Named
                    && !self.is_enum_holding_every_value(&ret.ty)
                {
                    return Err(refuse(UnsupportedSignature::ClassByValueReturn.to_string()));
                }
                let annotated = self.convert_boxed_type(Box::new(ret.ty.clone()), ns)?;
                if self.closure_loses_volatile(&annotated, signature.is_function_pointer()) {
                    return Err(refuse(UnsupportedSignature::VolatileReturn.to_string()));
                }
                if !matches!(
                    (ret.kind, annotated.ty.as_ref()),
                    (
                        SignatureTypeKind::Scalar | SignatureTypeKind::Named,
                        Type::Path(_)
                    ) | (SignatureTypeKind::Pointer, Type::Ptr(_))
                ) {
                    return Err(refuse("it returns an unsupported type".to_string()));
                }
                spellings.push(self.type_converter.parameter_spelling(&annotated));
                declared_ret = Some(TypeConverter::declared_cpp_type(&annotated));
                deps.extend(annotated.types_encountered.iter().cloned());
                Some((*annotated.ty).clone().into())
            }
        };
        let key = quote! { (#(#converted_params),*) -> #converted_ret }.to_string();
        let identity = signature.identity().unwrap_or_else(|| key.clone());
        let cpp = spellings
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .map(|mut spellings| {
                let ret_spelling = if ret.is_some() {
                    spellings.pop().unwrap_or_default()
                } else {
                    "void".to_string()
                };
                format!(
                    "{}<{ret_spelling}({})>",
                    CppName::std("function").written(),
                    spellings.join(", ")
                )
            });
        let declared = declared_params
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .and_then(|params| match declared_ret {
                None => Some(FunctionValueCpp { params, ret: None }),
                Some(ret) => ret.map(|ret| FunctionValueCpp {
                    params,
                    ret: Some(ret),
                }),
            });
        Ok(ConvertedSignature {
            params: converted_params,
            ret: converted_ret,
            cpp,
            declared,
            deps,
            key,
            identity,
        })
    }

    /// Whether a closure's parameter or return type, converted to `annotated`,
    /// had a `volatile` which an alias hid from `function_signatures`: by its
    /// rule, any but a function pointer's pointer to a `volatile` class or
    /// enum.
    fn closure_loses_volatile(
        &self,
        annotated: &Annotated<Box<Type>>,
        function_pointer: bool,
    ) -> bool {
        let pointee_is_volatile = annotated.has_volatile_pointee();
        let decision =
            if annotated.unwritten_volatile() != type_converter::UnwrittenVolatile::Nowhere {
                cv_policy::decide(
                    CvPosition::ClosureBuriedPointee,
                    CvShape::volatile(Object::Any),
                )
            } else if let Type::Ptr(ptr) = annotated.ty.as_ref() {
                cv_policy::decide(
                    CvPosition::ClosurePointee { function_pointer },
                    CvShape::new(false, pointee_is_volatile, self.volatile_object(&ptr.elem)),
                )
            } else {
                cv_policy::decide(
                    CvPosition::ClosureValue,
                    CvShape::new(false, pointee_is_volatile, Object::Any),
                )
            };
        decision == Decision::Refuse(CvRefusal::VolatileInClosure)
    }

    /// The opaque type a `std::function` of this signature is in Rust,
    /// wherever C++ hands one over or takes one back: one per signature,
    /// which gets its members from [`Self::add_function_value_members`].
    fn function_value_type(
        &mut self,
        signature: &FunctionSignature,
        ns: &Namespace,
    ) -> Result<QualifiedName, ConvertErrorFromCpp> {
        let refuse = ConvertErrorFromCpp::UnsupportedFunctionValueSignature;
        let converted = self.convert_signature(signature, ns, refuse)?;
        if let Some(name) = self.function_types_by_identity.get(&converted.identity) {
            return Ok(name.clone());
        }
        let SignatureShape::Supported { params, ret } = &signature.shape else {
            unreachable!("an unsupported signature is refused above")
        };
        let cpp = converted
            .cpp
            .ok_or_else(|| refuse("autocxx cannot spell one of its types in C++".to_string()))?;
        let directive = self
            .function_type_directives
            .get(&converted.identity)
            .cloned();
        let declared = converted
            .declared
            .ok_or_else(|| refuse("autocxx cannot spell one of its types in C++".to_string()))?;
        let (name, api) = self
            .type_converter
            .function_type(cpp, declared, directive.as_ref());
        if let Some(api) = api {
            self.extra_apis.push(api);
        }
        self.function_types_by_identity
            .insert(converted.identity, name.clone());
        self.function_value_types
            .entry(name.clone())
            .or_insert_with(|| FunctionValueSignature {
                params: params.iter().map(|p| p.ty.clone().into()).collect(),
                ret: ret.as_ref().map(|r| r.ty.clone().into()),
            });
        Ok(name)
    }

    /// Whether `ty`, a type a closure takes or returns by value, names an enum
    /// whose Rust type holds every value C++ may store in one.
    fn is_enum_holding_every_value(&self, ty: &Type) -> bool {
        match ty {
            Type::Path(path) if path.qself.is_none() => self
                .enums_holding_every_value
                .contains(&QualifiedName::from_type_path(path)),
            _ => false,
        }
    }

    /// Refuses a `const` reference crossing between a `std::function` and
    /// Rust unless every object C++ may refer to is a valid value of the Rust
    /// type: a scalar, which `function_signatures` recognises by its path,
    /// `std::string`, a class these bindings declare and an enum whose Rust
    /// type holds every value. Any other enum is refused: C++ may hold any
    /// value of its underlying type in one while its Rust type allows only the
    /// enumerators. So is anything else. An alias is seen through before
    /// this, by `function_signatures`.
    fn check_closure_referent(
        &self,
        ty: &Type,
        index: usize,
        refuse: fn(String) -> ConvertErrorFromCpp,
    ) -> Result<(), ConvertErrorFromCpp> {
        let refused = |what: &str| Err(refuse(format!("parameter {} refers to {what}", index + 1)));
        let Some(Type::Path(referent)) = closure_referent(ty) else {
            return refused("an unsupported type");
        };
        if is_signature_scalar(&Type::Path(referent.clone())) {
            return Ok(());
        }
        let name = QualifiedName::from_type_path(referent);
        if self.enums_holding_every_value.contains(&name) {
            Ok(())
        } else if self.enums.contains(&name) {
            refused("an enum, whose values C++ may pass outside its enumerators")
        } else if self.closure_referent_classes.contains(&name)
            || StdKind::of(&name) == Some(StdKind::String)
        {
            Ok(())
        } else {
            refused("an unsupported type")
        }
    }

    /// Whether C++ can copy an object of this type out of `volatile` storage by
    /// reading it - a built-in, an enumeration or a pointer. Copying a class
    /// calls a constructor, and an implicitly declared copy constructor takes
    /// `const T&` or `T&`, neither of which a `volatile T` lvalue binds to.
    fn copyable_out_of_volatile(&self, ty: &Type) -> bool {
        matches!(
            self.volatile_object(ty),
            Object::Scalar | Object::Enum | Object::Pointer
        )
    }

    /// What `ty` is to the qualifier policy.
    fn volatile_object(&self, ty: &Type) -> Object {
        match ty {
            Type::Ptr(_) => Object::Pointer,
            Type::Path(p) => {
                let tn = QualifiedName::from_type_path(p);
                if known_types().copyable_from_volatile(&tn) {
                    Object::Scalar
                } else if self.enums.contains(&tn) {
                    Object::Enum
                } else {
                    Object::Class
                }
            }
            _ => Object::Any,
        }
    }

    /// The same question asked of the other language, for the pointee position,
    /// where *Rust* performs the copy: `VolatilePtr::read` is a
    /// `ptr::read_volatile`, so the Rust type has to be `Copy`, or reading
    /// would duplicate ownership of a value with a destructor.
    ///
    /// That is a narrower set than [`Self::copyable_out_of_volatile`], in two
    /// ways, and deliberately so in both. It leaves out enumerations, which C++
    /// copies by reading but whose generated Rust counterparts do not implement
    /// `Copy`. And it leaves out pointers, which are `Copy` and would read
    /// perfectly well, but whose C++ *spelling* is where this position's
    /// qualifiers go wrong: one written on a pointer binds to the declarator
    /// rather than reading left to right, so `T* const volatile` is not
    /// `const volatile T*` and cannot be spelled by putting the qualifiers in
    /// front. A register whose contents are an address is also not the idiom
    /// any of this exists for.
    fn readable_by_rust_out_of_volatile(ty: &Type) -> bool {
        match ty {
            Type::Path(p) => {
                known_types().copyable_from_volatile(&QualifiedName::from_type_path(p))
            }
            _ => false,
        }
    }

    /// The policy for a parameter or return whose *pointee* C++ qualified
    /// `volatile`.
    ///
    /// Rust performs the access through whatever it is handed, so it is handed
    /// an `autocxx::VolatilePtr<T>`, whose `read` and `write` are the volatile
    /// access. Not a `*mut T`, which is read with an ordinary load; and
    /// emphatically not the `&T` a C++ reference would otherwise become, since
    /// a Rust shared reference promises the referent does not change while it
    /// lives, and a register changes when nothing in the program touched it.
    ///
    /// The bridge carries the bare pointer either way. What differs by
    /// direction is the wrapper's own C++: on the way in the qualifier is added
    /// back implicitly by the call, and on the way out it has to be cast off,
    /// there being no way to spell it on the bridge.
    ///
    /// `None` where the pointee is not one Rust reads - a class, an
    /// enumeration, a pointer. The handle exists for the position where Rust
    /// performs the access, and where it does not, autocxx's existing treatment
    /// of the pointer or reference is already right: it passes an address C++
    /// dereferences, which is what a `volatile` object of class type wants.
    /// Answering `None` rather than refusing is what keeps a copy constructor
    /// taking `const volatile T&` bindable.
    fn volatile_pointee_policy(converted: &Type, is_return: bool) -> Option<TypeConversionPolicy> {
        let (pointee, is_mut, was_reference) = match converted {
            Type::Ptr(p) => ((*p.elem).clone(), ptr_is_mut(&p.mutability), false),
            Type::Reference(r) => ((*r.elem).clone(), r.mutability.is_some(), true),
            Type::Path(p) => (
                extract_pinned_mutable_reference_type(p)?.clone(),
                true,
                true,
            ),
            _ => return None,
        };
        if !Self::readable_by_rust_out_of_volatile(&pointee) {
            return None;
        }
        let cpp = match (is_return, was_reference) {
            (true, true) => PointerCppConversion::FromVolatileReferenceToPointer,
            (true, false) => PointerCppConversion::FromVolatilePointerToPointer,
            // The wrapper's parameter is unqualified, and the call has to put
            // the qualifier back explicitly rather than let the conversion do
            // it: implicit qualification happens after overload resolution, so
            // a name with both a `volatile`-pointee overload and a plain one
            // would resolve to the plain one and the binding for the other
            // would silently call it.
            (false, true) => PointerCppConversion::FromPointerToVolatileReference,
            (false, false) => PointerCppConversion::FromPointerToVolatilePointer,
        };
        let rust = if is_return {
            PointerRustConversion::FromPointerToVolatilePtr
        } else {
            PointerRustConversion::FromVolatilePtrToPointer
        };
        Some(TypeConversionPolicy::pointer(
            BridgePointer::to(pointee, is_mut),
            cpp,
            rust,
        ))
    }

    /// The policy for a parameter pointing or referring to a `volatile`
    /// object Rust does not read: a class, an enumeration or a pointer. Rust
    /// lends an address as it does for any such parameter, and the wrapper
    /// puts the qualifier back with a cast before the call, for the reason
    /// [`PointerCppConversion::FromPointerToVolatilePointer`] gives: cxx's
    /// own declaration cannot spell it, and an implicit conversion would let
    /// an unqualified overload win. `None` for any other kind of parameter.
    /// `bare_reference` keeps a reference a plain Rust reference whatever the
    /// unsafety policy, as a copy constructor's source has to be.
    fn volatile_object_parameter_policy(
        &self,
        annotated: &Annotated<Box<Type>>,
        bare_reference: bool,
    ) -> Option<TypeConversionPolicy> {
        let reference = if !bare_reference
            && matches!(
                self.config.unsafe_policy,
                UnsafePolicy::ReferencesWrappedAllFunctionsSafe
            ) {
            PointerRustConversion::FromReferenceWrapperToPointer
        } else {
            PointerRustConversion::FromReferenceToPointer
        };
        let (pointee, is_mut, cpp, rust) = match (&annotated.kind, annotated.ty.as_ref()) {
            (type_converter::TypeKind::Pointer, Type::Ptr(p)) => (
                p.elem.as_ref(),
                ptr_is_mut(&p.mutability),
                PointerCppConversion::FromPointerToVolatilePointer,
                PointerRustConversion::None,
            ),
            (type_converter::TypeKind::Reference, Type::Reference(r)) => (
                r.elem.as_ref(),
                false,
                PointerCppConversion::FromPointerToVolatileReference,
                reference,
            ),
            (type_converter::TypeKind::MutableReference, Type::Path(p)) => (
                extract_pinned_mutable_reference_type(p)?,
                true,
                PointerCppConversion::FromPointerToVolatileReference,
                reference,
            ),
            _ => return None,
        };
        Some(TypeConversionPolicy::pointer(
            BridgePointer::to(pointee.clone(), is_mut),
            cpp,
            rust,
        ))
    }

    fn argument_conversion_details(
        &self,
        annotated_type: &Annotated<Box<Type>>,
        is_move_constructor: bool,
        force_rust_conversion: Option<ForcedRustConversion>,
        sophistication: TypeConversionSophistication,
        is_self: bool,
        is_placement_return_destination: bool,
    ) -> Result<TypeConversionPolicy, ConvertErrorFromCpp> {
        let is_subclass_holder = match &annotated_type.kind {
            type_converter::TypeKind::SubclassHolder(holder) => Some(holder),
            _ => None,
        };
        let is_rvalue_ref = matches!(
            annotated_type.kind,
            type_converter::TypeKind::RValueReference
        );
        // Every C++ reference in a parameter position, const or mutable.
        // What reads it is `unsafe_references_wrapped`, in the two branches
        // below which test it: there this decides which parameters become a
        // wrapper rather than a Rust reference. A mutable one has to be in
        // here. Left out, it stayed `Pin<&mut T>` - a Rust mutable
        // reference to an object C++ is entitled to hold other references to,
        // and ruling out exactly that aliasing is what the mode is for.
        //
        // The receiver `is_self` stands for is a C++ reference too, and a
        // mutable one whenever the method is non-const, and it has always been
        // wrapped. A parameter now takes that same route through those same
        // two branches, which is why nothing below had to learn about
        // mutability. The C++ side is unchanged either way: the shim takes a
        // pointer and dereferences it into the reference the function asked
        // for.
        //
        // The third reader is the POD branch further down, and it sees no
        // difference: what arrives there for a mutable reference is
        // `Pin<&mut T>`, and `Pin` is a known type, so that arm was already
        // taken by its other disjunct under every policy.
        let is_reference = matches!(
            annotated_type.kind,
            type_converter::TypeKind::Reference | type_converter::TypeKind::MutableReference
        ) || is_self;
        let rust_conversion_forced = force_rust_conversion.is_some();
        let ty = &*annotated_type.ty;
        // Nothing below decays an array, and for the shapes
        // `check_signature_array` turns down cxx would not write the C++ this
        // parameter was declared with. Said here rather than left to the
        // catch-all at the end of this match, which hands whatever it is to
        // cxx unconverted - which is where a `std::array` parameter goes, cxx
        // spelling it back as the `std::array` it came from.
        self.check_signature_array(ty)?;
        // A `std::string_view` parameter, in any of the spellings C++ has for
        // one. The view is built in the C++ wrapper over bytes Rust lends for
        // the call - see `WholeCppConversion::FromRustBytesToStringView` - so
        // this is decided here, ahead of the reference handling below, which
        // would otherwise hand out a `&`/`CppRef` to a type Rust has no way to
        // make one of.
        //
        // A `const&` binds to that temporary for the duration of the call,
        // which is as long as the view's own characters are guaranteed to be
        // there anyway. A *mutable* reference is an out-parameter: C++ would
        // write a view of its own into the slot, over storage whose lifetime
        // nothing has checked, and there is nothing for Rust to receive it
        // into.
        //
        // Every other shape is refused, and refusing is not optional here the
        // way it is for the `rust::Str*` this resembles. `rust::Str` is `&str`,
        // a type Rust has, so a pointer to one is a pointer to something;
        // `std::string_view` has no Rust spelling at all, and a parameter
        // which kept one would put a name nothing defines into the bridge, for
        // cxx to report as a bug in autocxx.
        if let Some(sv) = string_view_parameter(ty) {
            return match sv {
                StringViewParameter::Buildable(ty) => {
                    if self.config.exclude_utilities() {
                        Err(ConvertErrorFromCpp::StringViewWithoutUtilities)
                    } else {
                        Ok(TypeConversionPolicy::whole(
                            ty.clone(),
                            WholeCppConversion::FromRustBytesToStringView {
                                by_reference: matches!(
                                    annotated_type.ty.as_ref(),
                                    Type::Reference(_)
                                ),
                            },
                            WholeRustConversion::FromBytes,
                        ))
                    }
                }
                StringViewParameter::Mutable => Err(ConvertErrorFromCpp::MutableStringViewRef),
                StringViewParameter::Indirect => Err(ConvertErrorFromCpp::IndirectStringView),
            };
        }
        if let Some(holder_id) = is_subclass_holder {
            let subclass = SubclassName::from_holder_name(holder_id);
            let sync = self.config.is_sync_subclass(&subclass.id().to_string());
            return Ok({
                let ty = parse_quote! {
                    rust::Box<#holder_id>
                };
                TypeConversionPolicy::whole(
                    ty,
                    WholeCppConversion::Move,
                    WholeRustConversion::ToBoxedUpHolder(subclass, sync),
                )
            });
        } else if matches!(
            force_rust_conversion,
            Some(ForcedRustConversion::Pointer(
                PointerRustConversion::FromPlacementParamToNewReturn
            ))
        ) && matches!(sophistication, TypeConversionSophistication::Regular)
        {
            return Ok(TypeConversionPolicy::pointer(
                BridgePointer::from_type(ty).ok_or_else(|| {
                    ConvertErrorFromCpp::ParameterWasNotAPointer(ty.to_token_stream().to_string())
                })?,
                PointerCppConversion::IgnoredPlacementPtrParameter,
                PointerRustConversion::FromPlacementParamToNewReturn,
            ));
        }
        // Before any of the branches below, which would otherwise make this an
        // ordinary pointer or reference and lose the qualifier with no trace.
        // The type converter recorded this, since it is the last place the
        // marker exists.
        if annotated_type.has_volatile_pointee() {
            // The handle is made for exactly the pointees Rust reads.
            let handle = Self::volatile_pointee_policy(ty, false);
            // A copy constructor's source is forced to the identity, and
            // takes the cast as well: without it a constructor template
            // taking `const U&` is the better match for the source.
            let bare_reference =
                matches!(force_rust_conversion, Some(ForcedRustConversion::Identity));
            let casts = (bare_reference || !rust_conversion_forced) && !is_move_constructor;
            // An rvalue reference to a scalar is turned down rather than
            // handled. Conversion has already made it the same pointer a `T&`
            // becomes, so the handle could not say which it was, and what
            // distinguishes one - that it may be moved out of - is not
            // something `volatile` storage offers. Only a move constructor's
            // source is cast to an rvalue reference: elsewhere an overload
            // taking `T&&` would be called in its place.
            let position = if !is_rvalue_ref {
                CvPosition::ParamPointee
            } else if casts && self.refuses_volatile_object_rvalue {
                CvPosition::ParamRvalueReferent
            } else {
                CvPosition::MoveSource
            };
            let object = if handle.is_some() {
                Object::Scalar
            } else {
                Object::Class
            };
            match cv_policy::decide(position, CvShape::volatile(object)) {
                Decision::Refuse(CvRefusal::VolatileRValueReference) => {
                    return Err(ConvertErrorFromCpp::VolatileRValueReference);
                }
                Decision::Bind(RustForm::VolatileHandle) => {
                    if let Some(policy) = handle {
                        return Ok(policy);
                    }
                }
                Decision::Bind(RustForm::QualifierCastOn) if casts => {
                    if let Some(policy) =
                        self.volatile_object_parameter_policy(annotated_type, bare_reference)
                    {
                        return Ok(policy);
                    }
                }
                _ => {}
            }
        }
        Ok(match ty {
            Type::Path(p) => {
                let ty = ty.clone();
                let tn = QualifiedName::from_type_path(p);
                if matches!(
                    self.config.unsafe_policy,
                    UnsafePolicy::ReferencesWrappedAllFunctionsSafe
                ) && is_reference
                    && !rust_conversion_forced
                // must be std::pin::Pin<&mut T>
                {
                    let unwrapped_type =
                        extract_pinned_mutable_reference_type(p).ok_or_else(|| {
                            ConvertErrorFromCpp::ParameterWasNotAPointer(
                                ty.to_token_stream().to_string(),
                            )
                        })?;
                    TypeConversionPolicy::pointer(
                        BridgePointer::to(unwrapped_type.clone(), true),
                        PointerCppConversion::FromPointerToReference,
                        PointerRustConversion::FromReferenceWrapperToPointer,
                    )
                } else if self.pod_safe_types.contains(&tn) {
                    if known_types().lacks_copy_constructor(&tn) {
                        TypeConversionPolicy::whole(
                            ty,
                            WholeCppConversion::Move,
                            WholeRustConversion::None,
                        )
                    } else if is_reference || known_types().is_known_type(&tn) {
                        // A reference parameter - a `Pin<&mut T>` reaches us
                        // as a path, and `Pin` is itself POD-safe - is handed
                        // straight on: there is no value of ours to move, and
                        // the callee may want an lvalue. A built-in scalar is
                        // handed straight on too, being always copyable.
                        TypeConversionPolicy::new_unconverted(ty)
                    } else {
                        // A POD out of the user's own headers, by value. The
                        // Rust side owns it and destroys it after the call, so
                        // a wrapper should hand it over by move where C++
                        // allows one. Passing it bare asks for a copy
                        // constructor, which a type that opts into
                        // relocatability by declaring its own move constructor
                        // no longer has - and forcing wrapper generation then
                        // failed to compile. See google/autocxx#1252.
                        TypeConversionPolicy::whole(
                            ty,
                            WholeCppConversion::MoveOrCopy,
                            WholeRustConversion::None,
                        )
                    }
                } else if known_types().convertible_from_strs(&tn)
                    && !self.config.exclude_utilities()
                {
                    TypeConversionPolicy::whole(
                        ty,
                        WholeCppConversion::FromUniquePtrToValue,
                        WholeRustConversion::FromStr,
                    )
                } else if matches!(
                    sophistication,
                    TypeConversionSophistication::SimpleForSubclasses
                ) {
                    TypeConversionPolicy::whole(
                        ty,
                        WholeCppConversion::FromUniquePtrToValue,
                        WholeRustConversion::None,
                    )
                } else {
                    TypeConversionPolicy::whole(
                        ty,
                        WholeCppConversion::FromPtrToValue,
                        WholeRustConversion::FromValueParamToPtr,
                    )
                }
            }
            Type::Ptr(tp) => {
                let pointer = BridgePointer::to((*tp.elem).clone(), ptr_is_mut(&tp.mutability));
                let rust_conversion = force_rust_conversion.map_or(
                    PointerRustConversion::None,
                    ForcedRustConversion::on_pointer,
                );
                if is_move_constructor {
                    TypeConversionPolicy::pointer(
                        pointer,
                        if cv_policy::decide(
                            CvPosition::MoveSource,
                            CvShape::new(
                                false,
                                annotated_type.has_volatile_pointee(),
                                self.volatile_object(&tp.elem),
                            ),
                        ) == Decision::Bind(RustForm::Forwarded)
                        {
                            PointerCppConversion::FromPtrToVolatileMove
                        } else {
                            PointerCppConversion::FromPtrToMove
                        },
                        rust_conversion,
                    )
                } else if is_rvalue_ref
                    && matches!(
                        sophistication,
                        TypeConversionSophistication::SimpleForSubclasses
                    )
                    && !matches!(
                        self.config.unsafe_policy,
                        UnsafePolicy::ReferencesWrappedAllFunctionsSafe
                    )
                    && smart_pointer_bridged_by_value(&tp.elem)
                {
                    // A subclass overriding a method which takes a smart
                    // pointer by rvalue reference is handed a reference to
                    // the caller's pointer, which cxx can carry, rather than
                    // the pointer itself: the callee of a `T&&` takes the
                    // pointer only if it moves from it.
                    let is_const = !ptr_is_mut(&tp.mutability);
                    let elem = &tp.elem;
                    let ty: Type = if is_const {
                        parse_quote! { &#elem }
                    } else {
                        parse_quote! { &mut #elem }
                    };
                    TypeConversionPolicy::whole(
                        ty,
                        WholeCppConversion::RValueReferenceThroughReference { is_const },
                        WholeRustConversion::None,
                    )
                } else if is_rvalue_ref {
                    TypeConversionPolicy::whole(
                        (*tp.elem).clone(),
                        WholeCppConversion::FromPtrToRValueReference {
                            is_const: !ptr_is_mut(&tp.mutability),
                        },
                        WholeRustConversion::FromRValueParamToPtr,
                    )
                } else if matches!(
                    self.config.unsafe_policy,
                    UnsafePolicy::ReferencesWrappedAllFunctionsSafe
                ) && is_reference
                    && !rust_conversion_forced
                    && !is_placement_return_destination
                {
                    TypeConversionPolicy::pointer(
                        pointer,
                        PointerCppConversion::FromPointerToReference,
                        PointerRustConversion::FromReferenceWrapperToPointer,
                    )
                } else {
                    TypeConversionPolicy::pointer(
                        pointer,
                        PointerCppConversion::None,
                        rust_conversion,
                    )
                }
            }
            Type::Reference(TypeReference {
                elem, mutability, ..
            }) if matches!(
                self.config.unsafe_policy,
                UnsafePolicy::ReferencesWrappedAllFunctionsSafe
            ) && !rust_conversion_forced
                && !is_placement_return_destination =>
            {
                // A mutable C++ reference is a `Pin<&mut T>` by now, and took
                // the path branch above. `&mut T` here would mean the type
                // converter had stopped doing that, which is an autocxx bug
                // rather than anything wrong with the C++.
                if mutability.is_some() {
                    return Err(ConvertErrorFromCpp::ParameterWasNotAPointer(
                        ty.to_token_stream().to_string(),
                    ));
                }
                TypeConversionPolicy::pointer(
                    BridgePointer::to((**elem).clone(), false),
                    PointerCppConversion::FromPointerToReference,
                    PointerRustConversion::FromReferenceWrapperToPointer,
                )
            }
            _ => TypeConversionPolicy::whole(
                ty.clone(),
                WholeCppConversion::None,
                force_rust_conversion
                    .map_or(Ok(WholeRustConversion::None), |forced| forced.on_whole(ty))?,
            ),
        })
    }

    /// The return type, as [`Self::convert_return_type`] has it unless it is
    /// a `std::function` which converts no other way: then the function value
    /// type of its signature, by value or by `const` reference. See
    /// [`Self::function_value_type`].
    fn convert_function_return(
        &mut self,
        fun: &FuncToConvert,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        sophistication: TypeConversionSophistication,
    ) -> Result<ReturnTypeAnalysis, ConvertErrorFromCpp> {
        if let (Some(function_type), ReturnType::Type(arrow, _)) = (
            fun.function_type_return
                .as_ref()
                .filter(|f| f.signature.pointer.is_some() && f.passing == Passing::Value),
            &*fun.output,
        ) {
            return self.convert_function_pointer_return(function_type, *arrow, ns);
        }
        let converted = self.convert_return_type(&fun.output, ns, diagnostic_name, sophistication);
        let (Some(function_type), ReturnType::Type(arrow, _)) = (
            fun.function_type_return
                .as_ref()
                .filter(|f| f.signature.is_closure_target()),
            &*fun.output,
        ) else {
            return converted;
        };
        // Returned any other way, a `std::function` is refused: by reference
        // alike whichever shape the standard library gives it, behind a
        // pointer by name where bindgen names it (MSVC's library), which
        // converts.
        match function_type.passing {
            Passing::Value | Passing::ConstReference => {}
            Passing::MutableReference | Passing::RValueReference => {
                return Err(ConvertErrorFromCpp::UnsupportedStdFunction);
            }
            Passing::Other => {
                return match converted {
                    Ok(analysis) if analysis.deps.iter().any(is_std_function) => {
                        Err(ConvertErrorFromCpp::UnsupportedStdFunction)
                    }
                    other => other,
                };
            }
        }
        // As for a parameter: a return bound some other way before keeps that
        // binding.
        if let Ok(analysis) = &converted {
            if !analysis.deps.iter().any(is_std_function) {
                return converted;
            }
        }
        let path = self
            .function_value_type(&function_type.signature, ns)?
            .to_type_path();
        let ty: Type = match function_type.passing {
            Passing::ConstReference => parse_quote! { __bindgen_marker_Reference<*const #path> },
            _ => parse_quote! { #path },
        };
        self.convert_return_type(
            &ReturnType::Type(*arrow, Box::new(ty)),
            ns,
            diagnostic_name,
            sophistication,
        )
    }

    fn convert_return_type(
        &mut self,
        rt: &ReturnType,
        ns: &Namespace,
        diagnostic_name: &QualifiedName,
        sophistication: TypeConversionSophistication,
    ) -> Result<ReturnTypeAnalysis, ConvertErrorFromCpp> {
        Ok(match rt {
            ReturnType::Default => ReturnTypeAnalysis::default(),
            ReturnType::Type(rarrow, boxed_type) => {
                // Asked of the type as bindgen wrote it, since conversion peels
                // the marker off. Looked for underneath the `const` marker too,
                // because a `const volatile` return carries both. Only the top
                // level: a qualifier deeper in - on a pointee - is a position
                // autocxx does not handle at all, and a wrapper would not
                // rescue it, since the pointer type itself would still differ.
                let was_volatile = self.type_converter.is_volatile_through_aliases(boxed_type);
                let annotated_type = self.convert_boxed_type(boxed_type.clone(), ns)?;
                // Asked of the kind the type converter reports, because
                // conversion makes an rvalue reference the same pointer a
                // `T&` becomes, and of nothing earlier, because an alias for
                // one is an ordinary path until it is resolved.
                let returns_rvalue_reference = matches!(
                    annotated_type.kind,
                    type_converter::TypeKind::RValueReference
                );
                // A qualifier one level in, on what is pointed or referred to,
                // is the position Rust would perform the access through. The
                // type converter says so, for the same reason as the one
                // above: conversion peels the marker and no Rust pointer type
                // carries it on.
                let pointee_was_volatile = annotated_type.has_volatile_pointee();
                // One deeper than that has no wrapper to cast it away, and
                // C++ will not drop the qualifier by itself.
                let buried = CvShape::new(
                    false,
                    annotated_type.unwritten_volatile()
                        == type_converter::UnwrittenVolatile::Deeper,
                    Object::Any,
                );
                if cv_policy::decide(CvPosition::ReturnBuriedPointee, buried)
                    == Decision::Refuse(CvRefusal::BuriedVolatile)
                {
                    return Err(ConvertErrorFromCpp::BuriedVolatile);
                }
                let was_const = annotated_type.is_const();
                let declared_cpp = TypeConverter::declared_cpp_type(&annotated_type);
                let declared = signature_check::declared_type(&annotated_type, |name| {
                    self.type_converter.is_canonical_specialization(name)
                });
                let returned_instantiation = matches!(
                    annotated_type.kind,
                    type_converter::TypeKind::Regular
                        | type_converter::TypeKind::Reference
                        | type_converter::TypeKind::MutableReference
                        | type_converter::TypeKind::Pointer
                )
                .then(|| {
                    signature_check::declared_type(&annotated_type, |name| {
                        self.type_converter.is_completed_instantiation(name)
                    })
                })
                .flatten();
                let map_by_value = self.type_converter.specialization_by_value(&annotated_type);
                let specialization_cell = cv_policy::decide(
                    CvPosition::ReturnedSpecialization,
                    CvShape::new(was_const, false, Object::Any),
                );
                if let Some(refusal) = map_by_value.as_ref().and_then(|template| {
                    template.by_value_return_refusal(
                        specialization_cell
                            == Decision::Refuse(CvRefusal::SpecializationByConstValue),
                    )
                }) {
                    return Err(refusal);
                }
                // An imported instantiation is made straight into its
                // `UniquePtr` too: whether it moves is the other block's to know.
                let is_map_by_value = map_by_value.is_some()
                    || matches!(&*annotated_type.ty, Type::Path(p)
                        if self.imported_instantiations.contains(&QualifiedName::from_type_path(p)));
                let boxed_type = annotated_type.ty;
                let ty: &Type = boxed_type.as_ref();
                // The wrapper `was_volatile` asks for has `return f();` for a
                // body, copy-initializing an unqualified `T` from a `volatile
                // T`. For a scalar - a built-in, an enumeration or a pointer -
                // that is a read. For a class it needs a constructor taking
                // `volatile T&` or `const volatile T&`, which C++ does not
                // implicitly declare, so the wrapper does not compile at the
                // C++14 autocxx generates for. C++17 initializes the result
                // directly and would accept it; the floor is what is built
                // against, so the class case is turned down rather than made
                // to depend on the standard in use.
                let value_cell = cv_policy::decide(
                    CvPosition::ReturnValue,
                    CvShape::new(was_const, was_volatile, self.volatile_object(ty)),
                );
                if value_cell == Decision::Refuse(CvRefusal::VolatileReturn) {
                    return Err(ConvertErrorFromCpp::VolatileReturn(
                        diagnostic_name.to_cpp_name(),
                    ));
                }
                let returned_by_wrapper = value_cell == Decision::Bind(RustForm::ReturnedByWrapper);
                // As for a parameter.
                self.check_signature_array(ty)?;
                // No return position works: Rust has no type which is a view,
                // so there is nothing for one to arrive as. Asked of the
                // converted type as well as of the names met on the way to it,
                // because the two miss different things: a typedef to a
                // reference resolves to a type mentioning the view while
                // recording only the alias among its dependencies, and a
                // container records the payload without the converted type
                // naming it.
                //
                // Ahead of the `volatile` pointee branch below, which answers
                // with a conversion rather than a refusal: a view is turned
                // down whatever else is true of the return.
                if mentions_string_view(ty)
                    || annotated_type
                        .types_encountered
                        .iter()
                        .any(|tn| known_types().is_string_view(tn))
                {
                    return Err(ConvertErrorFromCpp::StringViewOutOfCpp);
                }
                // C++ handed back the address of storage it qualified
                // `volatile`, so Rust is the side which will perform the
                // accesses. Answered before the branches below, which would
                // make this an ordinary pointer or reference.
                let volatile_pointee_conversion = if pointee_was_volatile {
                    Self::volatile_pointee_policy(ty, true)
                } else {
                    None
                };
                let pointee_position = if returns_rvalue_reference {
                    CvPosition::ReturnRvalueReferent
                } else {
                    CvPosition::ReturnPointee
                };
                // The handle is made for exactly the pointees Rust reads.
                let pointee_object = if volatile_pointee_conversion.is_some() {
                    Object::Scalar
                } else {
                    Object::Class
                };
                match cv_policy::decide(
                    pointee_position,
                    CvShape::new(false, pointee_was_volatile, pointee_object),
                ) {
                    Decision::Refuse(CvRefusal::VolatileRValueReference) => {
                        return Err(ConvertErrorFromCpp::VolatileRValueReference);
                    }
                    Decision::Refuse(_) => {
                        return Err(ConvertErrorFromCpp::VolatileIndirectReturn(
                            diagnostic_name.to_cpp_name(),
                        ));
                    }
                    Decision::Bind(_) => {}
                }
                if let Some(conversion) = volatile_pointee_conversion {
                    return Ok(ReturnTypeAnalysis {
                        rt: ReturnType::Type(*rarrow, boxed_type.clone()),
                        conversion: Some(conversion),
                        was_reference: false,
                        was_mutable_reference: false,
                        was_rvalue_reference: false,
                        was_const,
                        was_volatile,
                        returned_by_wrapper,
                        is_scalar_value: false,
                        deps: annotated_type.types_encountered,
                        placement_param_needed: None,
                        declared,
                        returned_instantiation: None,
                        declared_cpp: None,
                    });
                }
                let mut analysis = match ty {
                    Type::Path(p)
                        if !self
                            .pod_safe_types
                            .contains(&QualifiedName::from_type_path(p)) =>
                    {
                        let tn = QualifiedName::from_type_path(p);
                        if self.moveit_safe_types.contains(&tn)
                            && matches!(sophistication, TypeConversionSophistication::Regular)
                        {
                            // This is a non-POD type we want to return to Rust as an `impl New` so that callers
                            // can decide whether to store this on the stack or heap.
                            // That means, we do not literally _return_ it from C++ to Rust. Instead, our call
                            // from Rust to C++ will include an extra placement parameter into which the object
                            // is constructed.
                            let fnarg = parse_quote! {
                                placement_return_type: *mut #ty
                            };
                            let (fnarg, analysis) = self.convert_fn_arg(
                                &fnarg,
                                ns,
                                diagnostic_name,
                                None,
                                false,
                                false,
                                Some(ForcedRustConversion::Pointer(
                                    PointerRustConversion::FromPlacementParamToNewReturn,
                                )),
                                TypeConversionSophistication::Regular,
                                false,
                                None,
                            )?;
                            ReturnTypeAnalysis {
                                rt: ReturnType::Default,
                                conversion: Some(TypeConversionPolicy::new_for_placement_return(
                                    ty.clone(),
                                )),
                                was_const,
                                was_volatile,
                                returned_by_wrapper,
                                deps: annotated_type.types_encountered,
                                placement_param_needed: Some((fnarg, analysis)),
                                declared,
                                ..Default::default()
                            }
                        } else {
                            // There are some types which we can't currently represent within a moveit::new::New.
                            // That's either because we are obliged to stick to existing protocols for compatibility
                            // (CxxString) or because they're a concrete type where we haven't attempted to do
                            // the analysis to work out the type's size. For these, we always return a plain old
                            // UniquePtr<T>. These restrictions may be fixed in future.
                            let conversion = Some(if is_map_by_value {
                                TypeConversionPolicy::new_map_to_unique_ptr(ty.clone())
                            } else {
                                TypeConversionPolicy::new_to_unique_ptr(ty.clone())
                            });
                            ReturnTypeAnalysis {
                                rt: ReturnType::Type(*rarrow, boxed_type),
                                conversion,
                                was_const,
                                was_volatile,
                                returned_by_wrapper,
                                deps: annotated_type.types_encountered,
                                declared,
                                returned_instantiation,
                                ..Default::default()
                            }
                        }
                    }
                    _ => {
                        let was_mutable_reference = matches!(
                            annotated_type.kind,
                            type_converter::TypeKind::MutableReference
                        );
                        let was_reference = was_mutable_reference
                            || matches!(annotated_type.kind, type_converter::TypeKind::Reference);
                        // An *rvalue* reference is neither of those kinds. It
                        // reaches here as the same pointer the type converter
                        // makes of a `T&`, and nothing in Rust spells the
                        // difference, so the conversion has to carry it: a
                        // subclass peer's override must repeat the
                        // superclass's `T&&` exactly, and the `T* f()
                        // override` we used to generate overrides nothing and
                        // does not compile. See google/autocxx#837 for the
                        // ref-qualifier half of the same story.
                        let was_rvalue_reference = matches!(
                            annotated_type.kind,
                            type_converter::TypeKind::RValueReference
                        );
                        let wraps_references = matches!(
                            self.config.unsafe_policy,
                            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
                        );
                        let conversion = Some(if was_rvalue_reference {
                            TypeConversionPolicy::return_rvalue_reference(ty, wraps_references)?
                        } else if was_reference && wraps_references {
                            TypeConversionPolicy::return_reference_into_wrapper(ty)?
                        } else {
                            TypeConversionPolicy::new_unconverted(ty.clone())
                        });
                        let is_scalar_value = !was_reference
                            && !was_rvalue_reference
                            && self.copyable_out_of_volatile(ty);
                        ReturnTypeAnalysis {
                            rt: ReturnType::Type(*rarrow, boxed_type),
                            conversion,
                            was_reference,
                            was_mutable_reference,
                            was_rvalue_reference,
                            was_const,
                            was_volatile,
                            returned_by_wrapper,
                            is_scalar_value,
                            deps: annotated_type.types_encountered,
                            placement_param_needed: None,
                            declared,
                            returned_instantiation,
                            declared_cpp: None,
                        }
                    }
                };
                analysis.declared_cpp = declared_cpp;
                analysis
            }
        })
    }

    /// If a type has explicit constructors, bindgen will generate corresponding
    /// constructor functions, which we'll have already converted to `make_unique` methods.
    /// C++ mandates the synthesis of certain implicit constructors, to which we
    /// need to create bindings too. We do that here.
    /// It is tempting to make this a separate analysis phase, to be run later than
    /// the function analysis; but that would make the code much more complex as it
    /// would need to output a `FnAnalysisBody`. By running it as part of this phase
    /// we can simply generate the sort of thing bindgen generates, then ask
    /// the existing code in this phase to figure out what to do with it.
    ///
    /// Also fills out the [`PodAndConstructorAnalysis::constructors`] fields with information useful
    /// for further analysis phases.
    fn add_constructors_present(&mut self, apis: ApiVec<FnPrePhase1>) -> ApiVec<FnPrePhase2> {
        let virtual_bases_held_twice = if self.msvc_target {
            virtual_bases_held_twice(&self.ancestry)
        } else {
            HashMap::new()
        };
        let all_items_found = find_constructors_present(
            &apis,
            &self.instantiable_concrete_types,
            &virtual_bases_held_twice,
        );
        let (apis, ambiguous_super_calls) =
            refuse_ambiguous_overloads(apis, &all_items_found, &self.super_helpers);
        self.ambiguous_super_calls = ambiguous_super_calls;
        // The types Rust holds by value, and so the only ones for which an
        // `impl Drop` costs anything - see the destructor case below.
        let pod_types: HashSet<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::Struct {
                    name,
                    analysis:
                        PodAnalysis {
                            kind: TypeKind::Pod,
                            ..
                        },
                    ..
                } => Some(name.name.clone()),
                _ => None,
            })
            .collect();
        // C++ may have deleted some of the special members it declared for
        // `= default`. Withdraw those before we consider what to synthesize.
        let apis = discard_deleted_defaulted_members(apis, &all_items_found);
        let apis = overloaded_operators::withhold_uncopyable_receivers(
            apis,
            &all_items_found,
            &self.instantiable_concrete_types,
        );
        let constructor_templates: HashSet<QualifiedName> = self
            .member_function_templates
            .iter()
            .filter(|(_, members)| {
                members
                    .iter()
                    .any(|member| matches!(member.kind, CppMethodKind::Constructor))
            })
            .map(|(class, _)| class.clone())
            .collect();
        let apis = refuse_uncopyable_const_returns(apis, &all_items_found, &constructor_templates);
        let apis = refuse_outranked_special_members(apis);
        // Bindgen reports no special members of any of them.
        let concrete_types: HashSet<QualifiedName> = apis
            .iter()
            .filter_map(|api| match api {
                Api::ConcreteType { name, .. } => Some(name.name.clone()),
                _ => None,
            })
            .collect();
        let mut apis = comparison_operators::withhold_uncopyable_operands(
            apis,
            &all_items_found,
            &concrete_types,
        );
        // Filled in by the destructor case below, and read by the pass which
        // annotates each struct, so that codegen can assert what we assumed.
        let mut omitted_trivial_destructors: HashSet<QualifiedName> = HashSet::new();
        for (self_ty, items_found) in &all_items_found {
            // Asked before `exclude_impls` bows out, so that a
            // `block_constructors!` naming this class counts as matched
            // whichever of the two reasons stops the synthesis below. It is
            // redundant beside `exclude_impls!`, not wrong, and the class it
            // names is right here.
            let constructors_blocked = self
                .config
                .is_on_constructor_blocklist(&self_ty.to_cpp_name());
            if self.config.exclude_impls {
                // Only the synthesis below is skipped. The analysis above runs
                // either way, because withdrawing the special members C++
                // deletes is right whether or not we go on to add any.
                continue;
            }
            if constructors_blocked {
                continue;
            }
            let path = self_ty.to_type_path();
            if items_found.implicit_default_constructor_needed() {
                self.synthesize_special_member(
                    items_found,
                    "default_ctor",
                    &mut apis,
                    SpecialMemberKind::DefaultConstructor,
                    parse_quote! { this: *mut #path },
                );
            }
            if items_found.implicit_move_constructor_needed() {
                self.synthesize_special_member(
                    items_found,
                    "move_ctor",
                    &mut apis,
                    SpecialMemberKind::MoveConstructor,
                    parse_quote! { this: *mut #path, other: __bindgen_marker_RValueReference < *mut #path > },
                );
            }
            if items_found.implicit_const_copy_constructor_needed() {
                self.synthesize_special_member(
                    items_found,
                    "const_copy_ctor",
                    &mut apis,
                    SpecialMemberKind::CopyConstructor,
                    parse_quote! { this: *mut #path, other: __bindgen_marker_Reference < *const #path > },
                );
            }
            // A destructor which does nothing, on a type Rust holds by value,
            // is worse than useless. The `impl Drop` it needs costs the user
            // everything a type which implements `Drop` may not do: move a
            // field out, build one with `..other` update syntax, be `Copy`.
            // Nothing is bought with that, because `~T()` is trivial - C++
            // itself elides the call. Non-POD types keep their destructor: they
            // live behind a pointer or a `UniquePtr`, where an `impl Drop`
            // costs nothing, and `moveit!` on the stack wants it.
            //
            // We are not the last word on whether C++ destroys one trivially:
            // where bindgen replaced a field's type with a blob of bytes, the
            // rules were run over a fiction. The generated C++ therefore
            // asserts what we assumed - see
            // `codegen_cpp::generate_trivial_destructor_assertion` - which is
            // why the decision has to travel out of this loop.
            let destructor_would_do_nothing =
                items_found.destructor_is_trivial && pod_types.contains(self_ty);
            if destructor_would_do_nothing {
                omitted_trivial_destructors.insert(self_ty.clone());
            } else if items_found.implicit_destructor_needed() {
                self.synthesize_special_member(
                    items_found,
                    "destructor",
                    &mut apis,
                    SpecialMemberKind::Destructor,
                    parse_quote! { this: *mut #path },
                );
            }
        }
        self.add_inherited_constructors(&mut apis, &all_items_found);

        // Also, annotate each type with the constructors we found.
        let mut results = ApiVec::new();
        convert_apis(
            apis,
            &mut results,
            Api::fun_unchanged,
            |name, details, analysis| {
                let items_found = all_items_found.get(&name.name);
                let destructor_omitted_as_trivial =
                    omitted_trivial_destructors.contains(&name.name);
                let undestroyable_member = self.type_converter.undestroyable_member_of(&name.name);
                let implicit_withdrawn = self
                    .config
                    .is_on_constructor_blocklist(&name.name.to_cpp_name());
                Ok(Box::new(std::iter::once(Api::Struct {
                    name,
                    details,
                    analysis: PodAndConstructorAnalysis {
                        pod: analysis,
                        constructors: if let Some(items_found) = items_found {
                            PublicConstructors::from_items_found(
                                items_found,
                                destructor_omitted_as_trivial,
                                undestroyable_member,
                                implicit_withdrawn,
                            )
                        } else {
                            PublicConstructors::default()
                        },
                    },
                })))
            },
            Api::enum_unchanged,
            Api::typedef_unchanged,
            Api::subclass_unchanged,
        );
        results
    }

    /// Give each class the constructors a `using Base::Base;` in it inherits,
    /// as C++ does: each public constructor of the base taking arguments
    /// other than its copy and move constructors. autocxx calls one by
    /// constructing the class with the base constructor's arguments, so it
    /// binds only one C++ would pick for them: none taking as many arguments
    /// as a constructor the class declares, or as a candidate another
    /// using-declaration of the class inherits, whatever its access, and none
    /// copying the class or one of its bases. Those exist only where the base
    /// is reached once and the rest of the class can be initialized as its
    /// defaulted default constructor would, see
    /// [`ItemsFound::constructors_inheritable_from`]. Bases come first, so a
    /// class inherits what its base inherited. A public using-declaration
    /// which brings in none leaves a note saying why.
    fn add_inherited_constructors(
        &mut self,
        apis: &mut ApiVec<FnPrePhase1>,
        all_items_found: &HashMap<QualifiedName, ItemsFound>,
    ) {
        if self.config.exclude_impls {
            return;
        }
        let mut facts = ConstructorFacts {
            constructors: reported_constructors(apis),
            spellings: cpp_spellings_of_classes(apis),
            templated: HashSet::new(),
            typedefs: typedef_targets(apis),
        };
        let mut inherited = Vec::new();
        let mut notes = Vec::new();
        for class in self.bases_first(all_items_found.keys()) {
            if self
                .config
                .is_on_constructor_blocklist(&class.to_cpp_name())
            {
                continue;
            }
            let Some(items_found) = all_items_found.get(class) else {
                continue;
            };
            let funs = self.constructors_inherited_by(class, items_found, &facts, &mut notes);
            // What the class inherits is a candidate when a class deriving
            // from it inherits in turn, bound or not.
            let bases: Vec<QualifiedName> = self
                .constructor_usings(class)
                .into_iter()
                .filter_map(|using| self.constructors_inherited_from(class, using))
                .collect();
            if bases
                .iter()
                .any(|base| facts.has_constructor_template(self, base))
            {
                facts.templated.insert(class.clone());
            }
            let candidates: Vec<ReportedConstructor> = bases
                .iter()
                .filter_map(|base| facts.constructors.get(base))
                .flatten()
                .filter(|constructor| is_candidate(constructor.fun))
                .map(|constructor| ReportedConstructor {
                    fun: constructor.fun,
                    inheritable: funs.iter().any(|fun| std::ptr::eq(*fun, constructor.fun)),
                })
                .collect();
            facts
                .constructors
                .entry(class.clone())
                .or_default()
                .extend(candidates);
            inherited.extend(funs.into_iter().map(|fun| (class.clone(), fun.clone())));
        }
        let mut ordinals: HashMap<QualifiedName, usize> = HashMap::new();
        for (class, fun) in inherited {
            let ordinal = ordinals.entry(class.clone()).or_default();
            *ordinal += 1;
            self.inherit_constructor(apis, &class, *ordinal, fun);
        }
        self.file_member_notes(apis, notes);
    }

    /// `classes`, each after the bases of it among them.
    fn bases_first<'c>(
        &self,
        classes: impl Iterator<Item = &'c QualifiedName>,
    ) -> Vec<&'c QualifiedName> {
        let classes: Vec<&QualifiedName> = classes.collect();
        let mut ordered = Vec::new();
        let mut seen = HashSet::new();
        // Each entry is a class and whether its bases are already placed.
        let mut pending: Vec<(&QualifiedName, bool)> =
            classes.iter().rev().map(|class| (*class, false)).collect();
        while let Some((class, placed)) = pending.pop() {
            if placed {
                ordered.push(class);
            } else if seen.insert(class) {
                pending.push((class, true));
                for base in self.ancestry.get(class).into_iter().flat_map(|a| &a.bases) {
                    if let Some(base) = classes.iter().find(|class| **class == base) {
                        pending.push((*base, false));
                    }
                }
            }
        }
        ordered
    }

    /// The constructors the using-declarations `class` writes give it. Adds
    /// to `notes` why a public one gives none.
    fn constructors_inherited_by<'f>(
        &self,
        class: &QualifiedName,
        items_found: &ItemsFound,
        facts: &ConstructorFacts<'f>,
        notes: &mut Vec<MemberNote>,
    ) -> Vec<&'f FuncToConvert> {
        // Each base's inheritable constructors, once for a base named twice.
        // An instantiation has no source scope, and is told apart by how it
        // is written.
        let mut bases: Vec<(&UsingDeclaration, InheritableFrom<'_, 'f>)> = Vec::new();
        for using in self.constructor_usings(class) {
            if !bases.iter().any(|(seen, _)| {
                seen.source_scope == using.source_scope
                    && seen.specialization == using.specialization
                    && (using.specialization.is_none() || seen.written_scope == using.written_scope)
            }) {
                let found = self.inheritable_from(class, items_found, using, facts);
                bases.push((using, found));
            }
        }
        // What else a construction from given arguments may pick: the
        // class's own constructors and each base's candidates, the
        // inaccessible and deleted among them too.
        let own = facts.candidate_arguments(self, class);
        let from_bases: Vec<(&QualifiedName, Vec<RangeInclusive<usize>>)> = bases
            .iter()
            .filter_map(|(using, _)| using.source_scope.as_ref())
            .map(|base| (base, facts.candidate_arguments(self, base)))
            .collect();
        let related = facts.related_names(self.class_and_ancestor_names(class));
        let mut funs = Vec::new();
        for (using, found) in bases {
            let why = match found {
                Err(why) => Some(why),
                Ok(eligible) => {
                    let before = funs.len();
                    funs.extend(
                        eligible
                            .into_iter()
                            .filter(|constructor| {
                                let n = constructor.fun.declared_parameters();
                                !own.iter().any(|range| range.contains(&n))
                                    && !from_bases.iter().any(|(base, ranges)| {
                                        using.source_scope.as_ref() != Some(*base)
                                            && ranges.iter().any(|range| range.contains(&n))
                                    })
                                    && !(n == 1 && mentions_any(constructor.fun, &related))
                            })
                            .map(|constructor| constructor.fun),
                    );
                    (funs.len() == before).then(|| {
                        "each constructor it would inherit takes as many arguments as a \
                         constructor this class declares or another using-declaration in it \
                         inherits, or copies this class or one of its bases, so constructing \
                         this class with its arguments may call something else"
                            .to_string()
                    })
                }
            };
            if let (Some(why), CppVisibility::Public) = (why, using.visibility) {
                notes.push(inheriting_constructors_note(
                    class,
                    using,
                    &facts.spellings,
                    why,
                ));
            }
        }
        funs
    }

    /// The base whose constructors `using`, written in `class`, inherits, as
    /// [`UsingIndex::follow`] finds it.
    fn constructors_inherited_from(
        &self,
        class: &QualifiedName,
        using: &UsingDeclaration,
    ) -> Option<QualifiedName> {
        self.parse_callback_results
            .usings()
            .follow(class, using, &ConstructorSteps(&self.ancestry))
            .map(|followed| followed.declaring)
    }

    /// The using-declarations `class` writes which inherit constructors.
    fn constructor_usings(&self, class: &QualifiedName) -> Vec<&UsingDeclaration> {
        let index = self.parse_callback_results.usings();
        index
            .in_class(class)
            .iter()
            .filter(|using| index.introduces(class, using) == Introduces::Constructors)
            .collect()
    }

    /// The Rust names of `class` and of every class it derives from.
    fn class_and_ancestor_names(&self, class: &QualifiedName) -> HashSet<String> {
        let mut names = HashSet::new();
        let mut pending = vec![class];
        let mut seen = HashSet::new();
        while let Some(next) = pending.pop() {
            if seen.insert(next) {
                names.insert(next.get_final_item().to_string());
                pending.extend(self.ancestry.get(next).into_iter().flat_map(|a| &a.bases));
            }
        }
        names
    }

    /// The constructors of the base `using` names which `class` inherits, or
    /// why it inherits none.
    fn inheritable_from<'r, 'f>(
        &self,
        class: &QualifiedName,
        items_found: &ItemsFound,
        using: &UsingDeclaration,
        facts: &'r ConstructorFacts<'f>,
    ) -> InheritableFrom<'r, 'f> {
        let constructors = &facts.constructors;
        let spelling = |base: &QualifiedName| {
            facts
                .spellings
                .get(base)
                .cloned()
                .unwrap_or_else(|| base.to_cpp_name())
        };
        if using.specialization.is_some() {
            return Err(format!(
                "autocxx knows no constructors of {}: it binds none of a class template \
                 instantiation's",
                using.written_scope.as_deref().unwrap_or("its base")
            ));
        }
        let Some(base) = &using.source_scope else {
            return Err("autocxx could not tell which base it names".to_string());
        };
        // A class template instantiation is not among them.
        if self.constructors_inherited_from(class, using).is_none() {
            return Err(format!(
                "autocxx knows no constructors of {}: it binds none of a class template \
                 instantiation's",
                spelling(base)
            ));
        }
        if !reached_exactly_once(&self.ancestry, class, base, Inheritance::Any) {
            return Err(format!(
                "this class has {} as a base more than once, which C++ makes ambiguous",
                spelling(base)
            ));
        }
        // The most derived class initializes each virtual base itself, and
        // what that takes is not followed here.
        if !items_found.constructors_inheritable_from.contains(base) || self.has_virtual_base(class)
        {
            return Err(
                "C++ initializes the rest of the class as its defaulted default \
                 constructor would, and autocxx could not establish that it can"
                    .to_string(),
            );
        }
        let eligible: Vec<_> = constructors
            .get(base)
            .into_iter()
            .flatten()
            .filter(|constructor| constructor.inheritable)
            .collect();
        if !eligible.is_empty() {
            Ok(eligible)
        } else if constructors
            .get(base)
            .into_iter()
            .flatten()
            .any(|constructor| {
                inheritable_kind(constructor.fun)
                    && matches!(constructor.fun.facts.cpp_vis, CppVisibility::Public)
            })
        {
            Err(format!(
                "autocxx binds none of the public constructors of {} it would inherit",
                spelling(base)
            ))
        } else {
            Err(format!(
                "{} has no public constructor taking arguments other than a copy or move \
                 constructor, and autocxx inherits no other",
                spelling(base)
            ))
        }
    }

    /// Whether `class` or any class it derives from has a virtual base.
    fn has_virtual_base(&self, class: &QualifiedName) -> bool {
        let mut pending = vec![class];
        let mut seen = HashSet::new();
        while let Some(next) = pending.pop() {
            if seen.insert(next) {
                let Some(ancestry) = self.ancestry.get(next) else {
                    continue;
                };
                if !ancestry.virtual_bases.is_empty() {
                    return true;
                }
                pending.extend(&ancestry.bases);
            }
        }
        false
    }

    /// Add to `apis` the constructor of `class` which inherits the base's
    /// constructor `fun`: called on the class, with the base's parameters.
    fn inherit_constructor(
        &mut self,
        apis: &mut ApiVec<FnPrePhase1>,
        class: &QualifiedName,
        ordinal: usize,
        mut fun: FuncToConvert,
    ) {
        let Some(receiver) = fun.inputs.first_mut() else {
            return;
        };
        let syn::FnArg::Typed(syn::PatType { ty, .. }) = &mut receiver.0 else {
            return;
        };
        let Type::Ptr(TypePtr { elem, .. }) = &mut **ty else {
            return;
        };
        **elem = Type::Path(class.to_type_path());
        let ident = make_ident(generated_names::synthetic_special_member(
            self.config,
            class.get_final_item(),
            &format!("inherited_ctor{ordinal}"),
        ));
        // Named after the class, as `analyze_foreign_fn` tells a constructor.
        let cpp_name = self
            .nested_type_name_map
            .get(class)
            .cloned()
            .unwrap_or_else(|| class.get_final_item().to_string());
        let name = ApiName::new_with_cpp_name(
            class.get_namespace(),
            ident.clone(),
            Some(CppOriginalName::from_type_name_for_constructor(cpp_name)),
        );
        fun.ident = ident;
        fun.self_ty = Some(class.clone());
        fun.synthesized_this_type = Some(class.clone());
        fun.original_name = None;
        fun.provenance = Provenance::SynthesizedOther;
        fun.omitted_argument_form_of = None;
        fun.facts.defaulted_parameters = 0;
        let ns = class.get_namespace().clone();
        let mut any_errors = ApiVec::new();
        apis.extend(
            report_any_error(&ns, &mut any_errors, || {
                Ok(self.analyze_foreign_fn_and_subclasses(&name, Box::new(fun)))
            })
            .into_iter()
            .flatten(),
        );
        apis.append(&mut any_errors);
    }

    #[allow(clippy::too_many_arguments)] // it's true, but sticking with it for now
    fn synthesize_special_member(
        &mut self,
        items_found: &ItemsFound,
        label: &str,
        apis: &mut ApiVec<FnPrePhase1>,
        special_member: SpecialMemberKind,
        inputs: Punctuated<FnArg, Comma>,
    ) {
        let self_ty = items_found.name.as_ref().unwrap();
        let ident = make_ident(generated_names::synthetic_special_member(
            self.config,
            self_ty.name.get_final_item(),
            label,
        ));
        let cpp_name = if matches!(special_member, SpecialMemberKind::DefaultConstructor) {
            // Constructors (other than move or copy) are identified in `analyze_foreign_fn` by
            // being suffixed with the cpp_name, so we have to produce that.
            self.nested_type_name_map
                .get(&self_ty.name)
                .cloned()
                .or_else(|| Some(self_ty.name.get_final_item().to_string()))
                .map(CppOriginalName::from_type_name_for_constructor)
        } else {
            None
        };
        let fake_api_name =
            ApiName::new_with_cpp_name(self_ty.name.get_namespace(), ident.clone(), cpp_name);
        let self_ty = &self_ty.name;
        let ns = self_ty.get_namespace().clone();
        let mut any_errors = ApiVec::new();
        apis.extend(
            report_any_error(&ns, &mut any_errors, || {
                let special_member_desc = special_member_to_string(special_member);
                Ok(self.analyze_foreign_fn_and_subclasses(
                    &fake_api_name,
                    Box::new(FuncToConvert {
                        self_ty: Some(self_ty.clone()),
                        ident,
                        doc_attrs: make_doc_attrs(&format!("Synthesized {special_member_desc}."))
                            .into_iter()
                            .map(Into::into)
                            .collect(),
                        inputs: minisynize_punctuated(inputs),
                        output: ReturnType::Default.into(),
                        vis: parse_quote! { pub },
                        original_name: None,
                        synthesized_this_type: None,
                        add_to_trait: None,
                        synthetic_cpp: None,
                        provenance: Provenance::SynthesizedOther,
                        variadic: false,
                        omitted_argument_form_of: None,
                        function_type_params: Vec::new(),
                        function_type_return: None,
                        facts: FunctionFacts {
                            special_member: Some(special_member),
                            ..FunctionFacts::default()
                        },
                    }),
                ))
            })
            .into_iter()
            .flatten(),
        );
        apis.append(&mut any_errors);
    }
}

const fn special_member_to_string(special_member: SpecialMemberKind) -> &'static str {
    match special_member {
        SpecialMemberKind::DefaultConstructor => "default constructor",
        SpecialMemberKind::CopyConstructor => "copy constructor",
        SpecialMemberKind::MoveConstructor => "move constructor",
        SpecialMemberKind::Destructor => "destructor",
        SpecialMemberKind::AssignmentOperator => "assignment operator",
    }
}

/// Whether the analysis of a virtual method withholds it from Rust subclasses:
/// a `block_functions!` directive names it, or a `returns_borrow_from!`
/// directive covers it which no override could carry.
const fn withheld_from_subclasses(analysis: &FnAnalysis) -> bool {
    matches!(
        analysis.ignore_reason,
        Err(ConvertErrorWithContext(
            ConvertErrorFromCpp::FunctionBlocked
                | ConvertErrorFromCpp::BorrowSourceOnSubclassVirtual { .. }
                | ConvertErrorFromCpp::BorrowSourceOnSubclassPureVirtual { .. },
            _
        ))
    )
}

/// Whether any path runs from `derived` up to `ancestor`, through bases of
/// any access.
fn reached_at_all(
    ancestry: &HashMap<QualifiedName, Ancestry>,
    derived: &QualifiedName,
    ancestor: &QualifiedName,
) -> bool {
    // Bounded as in `reached_exactly_once`.
    fn walk(
        ancestry: &HashMap<QualifiedName, Ancestry>,
        derived: &QualifiedName,
        ancestor: &QualifiedName,
        depth: usize,
    ) -> bool {
        depth > 0
            && ancestry.get(derived).is_some_and(|here| {
                here.bases
                    .iter()
                    .any(|base| base == ancestor || walk(ancestry, base, ancestor, depth - 1))
            })
    }
    walk(ancestry, derived, ancestor, ancestry.len())
}

/// Whether cxx carries `ty` by value, as it does a `UniquePtr` or a
/// `SharedPtr`, rather than only behind a reference or another pointer.
pub fn smart_pointer_bridged_by_value(ty: &Type) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    matches!(
        known_types().cxx_generic_behavior(&QualifiedName::from_type_path(path)),
        CxxGenericType::CppUniquePtr | CxxGenericType::CppSharedPtr
    )
}

/// Whether `derived` holds exactly one `ancestor` base subobject reached
/// through the bases `inheritance` allows.
///
/// A base a member is reached through need not be a direct one, so a direct
/// base list does not answer whether `ancestor` is a base at all; and one
/// subobject is what says the member can be called through `derived`, because
/// two are two base subobjects and C++ rejects the conversion between them.
fn reached_exactly_once(
    ancestry: &HashMap<QualifiedName, Ancestry>,
    derived: &QualifiedName,
    ancestor: &QualifiedName,
    inheritance: Inheritance,
) -> bool {
    ancestor_subobjects(ancestry, derived, ancestor, inheritance) == Some(1)
}

/// How many `ancestor` base subobjects `derived` holds reached through the
/// bases `inheritance` allows, counting no further than two. Paths count as
/// one subobject where they meet at a base inherited virtually, which C++
/// shares between every path reaching it.
///
/// `None` where a class on the way has a base bindgen could not name - a
/// template instantiation, which it announces through no callback. Such a base
/// may lead to `ancestor` too, so a count taken without it would be an
/// undercount rather than an answer.
fn ancestor_subobjects(
    ancestry: &HashMap<QualifiedName, Ancestry>,
    derived: &QualifiedName,
    ancestor: &QualifiedName,
    inheritance: Inheritance,
) -> Option<usize> {
    let (count, complete) = known_ancestor_subobjects(ancestry, derived, ancestor, inheritance);
    complete.then_some(count)
}

/// As [`ancestor_subobjects`], counting only the subobjects reached through
/// bases bindgen named, and whether those are all there are: the count is a
/// lower bound where a class on the way has a base it could not name.
fn known_ancestor_subobjects(
    ancestry: &HashMap<QualifiedName, Ancestry>,
    derived: &QualifiedName,
    ancestor: &QualifiedName,
    inheritance: Inheritance,
) -> (usize, bool) {
    /// A base subobject: the base inherited virtually which it is or sits in,
    /// or else `derived`, then the bases inherited non-virtually down to it.
    type Subobject = Vec<QualifiedName>;

    /// Gathers the `ancestor` subobjects at or above `here`, stopping at two;
    /// `false` where a class on the way has a base bindgen could not name.
    // C++ forbids an inheritance cycle, but this graph is what bindgen
    // reported rather than the compiler's own, so bound the walk by the number
    // of classes there are: no path can be longer than that.
    fn walk(
        ancestry: &HashMap<QualifiedName, Ancestry>,
        here: (&QualifiedName, &Subobject),
        ancestor: &QualifiedName,
        inheritance: Inheritance,
        depth: usize,
        found: &mut HashSet<Subobject>,
    ) -> bool {
        let (class, subobject) = here;
        let Some(here) = ancestry.get(class).filter(|_| depth > 0) else {
            return true;
        };
        let mut complete = !here.has_unnamed_base;
        for base in here.bases(inheritance) {
            if found.len() > 1 {
                break;
            }
            let mut through = if here.virtual_bases.contains(base) {
                Vec::new()
            } else {
                subobject.clone()
            };
            through.push(base.clone());
            if base == ancestor {
                found.insert(through);
            } else {
                complete &= walk(
                    ancestry,
                    (base, &through),
                    ancestor,
                    inheritance,
                    depth - 1,
                    found,
                );
            }
        }
        complete
    }
    let mut found = HashSet::new();
    let complete = walk(
        ancestry,
        (derived, &vec![derived.clone()]),
        ancestor,
        inheritance,
        ancestry.len(),
        &mut found,
    );
    (found.len(), complete)
}

/// For each class holding a base both as a virtual base and as a base
/// subobject of its own, one such base.
///
/// A class declaring or inheriting a virtual base holds the one subobject of
/// it every virtual path shares; a non-virtual path to it is a second. Only
/// the paths through bases bindgen named are counted: a second subobject
/// inside a class template instantiation is not seen.
fn virtual_bases_held_twice(
    ancestry: &HashMap<QualifiedName, Ancestry>,
) -> HashMap<QualifiedName, QualifiedName> {
    let declaring_virtual_bases: Vec<(&QualifiedName, &Ancestry)> = ancestry
        .iter()
        .filter(|(_, here)| !here.virtual_bases.is_empty())
        .collect();
    ancestry
        .keys()
        .filter_map(|class| {
            declaring_virtual_bases
                .iter()
                .filter(|(declarer, _)| {
                    *declarer == class || reached_at_all(ancestry, class, declarer)
                })
                .flat_map(|(_, here)| &here.virtual_bases)
                .find(|base| {
                    known_ancestor_subobjects(ancestry, class, base, Inheritance::Any).0 > 1
                })
                .map(|base| (class.clone(), base.clone()))
        })
        .collect()
}

/// What C++ member name lookup finds for one name in one class.
enum MemberLookup {
    /// Neither the class nor any base declares the name.
    Nothing,
    /// Exactly one class does, however many paths reach it.
    Found(QualifiedName),
    /// More than one class does, so C++ would call the use ambiguous - or the
    /// ancestry is not known well enough to say which.
    Ambiguous,
}

/// Look a member name up in `class` the way C++ does: the class's own
/// declarations hide anything a base declares, and two bases declaring it is
/// ambiguous rather than a choice.
///
/// A declaration is anything of that name, not merely a function of it: a data
/// member, a nested type, a nested enum and a static data member all hide an
/// inherited function, and calling one is an error rather than a call. So
/// `declared` is consulted for what the class reported directly, and
/// `flat_scope` for the rest, a member of class `X` being an item bindgen put
/// in the enclosing mod as `X_member`.
///
/// Access is not consulted, because C++ does not consult it either until after
/// the name has been found - a private member of a base still hides a public
/// member of that base's own base.
///
/// The one rule left out is domination through a virtual base, which would
/// turn some of these `Ambiguous` answers into a class. It says nothing wrong,
/// only less: an inherited member left unbound is what happened before any of
/// this existed.
fn look_up_member(
    ancestry: &HashMap<QualifiedName, Ancestry>,
    declared: &HashMap<QualifiedName, HashSet<String>>,
    flat_scope: &HashSet<String>,
    class: &QualifiedName,
    name: &str,
) -> MemberLookup {
    // C++ forbids an inheritance cycle, but this graph is what bindgen
    // reported rather than the compiler's own, so bound the walk by the number
    // of classes there are: no path can be longer than that.
    fn walk(
        ancestry: &HashMap<QualifiedName, Ancestry>,
        declared: &HashMap<QualifiedName, HashSet<String>>,
        flat_scope: &HashSet<String>,
        class: &QualifiedName,
        name: &str,
        depth: usize,
    ) -> MemberLookup {
        if depth == 0 {
            return MemberLookup::Ambiguous;
        }
        if declared
            .get(class)
            .is_some_and(|declared| declared.contains(name))
            || flat_scope.contains(&format!("{class}_{name}"))
        {
            return MemberLookup::Found(class.clone());
        }
        let Some(here) = ancestry.get(class) else {
            return MemberLookup::Nothing;
        };
        if here.has_unnamed_base {
            return MemberLookup::Ambiguous;
        }
        let mut found = MemberLookup::Nothing;
        for base in &here.bases {
            let through_here = walk(ancestry, declared, flat_scope, base, name, depth - 1);
            found = match (found, through_here) {
                (MemberLookup::Ambiguous, _) | (_, MemberLookup::Ambiguous) => {
                    return MemberLookup::Ambiguous
                }
                (MemberLookup::Nothing, other) | (other, MemberLookup::Nothing) => other,
                (MemberLookup::Found(one), MemberLookup::Found(other)) if one == other => {
                    MemberLookup::Found(one)
                }
                (MemberLookup::Found(_), MemberLookup::Found(_)) => return MemberLookup::Ambiguous,
            };
        }
        found
    }
    walk(
        ancestry,
        declared,
        flat_scope,
        class,
        name,
        ancestry.len() + 1,
    )
}

/// Each function value type with members: see
/// [`FnAnalyzer::function_value_type`].
pub fn function_value_types<P: AnalysisPhase<FunAnalysis = FnAnalysis>>(
    apis: &ApiVec<P>,
) -> HashMap<QualifiedName, Vec<QualifiedName>> {
    let mut types: HashMap<QualifiedName, Vec<QualifiedName>> = HashMap::new();
    for api in apis.iter() {
        if let Api::Function {
            name,
            fun,
            analysis:
                FnAnalysis {
                    kind: FnKind::Method { impl_for, .. },
                    ignore_reason: Ok(()),
                    ..
                },
        } = api
        {
            if matches!(
                fun.synthetic_cpp,
                Some((
                    CppFunctionBody::FunctionValueCall
                        | CppFunctionBody::FunctionValueIsEmpty
                        | CppFunctionBody::FunctionValueCopy
                        | CppFunctionBody::FunctionValueFromPointer,
                    _
                ))
            ) {
                types
                    .entry(impl_for.clone())
                    .or_default()
                    .push(name.name.clone());
            }
        }
    }
    types
}

/// The closure glue each bound function's parameters need, once per holder,
/// in the order the functions come. See [`ClosureGlue`].
pub fn closure_glue(apis: &ApiVec<FnPhase>) -> Vec<ClosureGlue> {
    let mut seen = HashSet::new();
    apis.iter()
        .filter_map(|api| match api {
            Api::Function { analysis, .. } if analysis.ignore_reason.is_ok() => {
                Some(analysis.param_details.iter())
            }
            _ => None,
        })
        .flatten()
        .filter_map(|param| param.conversion.closure_glue())
        .filter(|glue| seen.insert(glue.holder.clone()))
        .cloned()
        .collect()
}

/// What passing a closure of `glue`'s signature needs: none of its own,
/// unless the closure returns a raw pointer, which C++ goes on to use as it
/// would a raw pointer argument Rust passed it.
const fn closure_unsafety(glue: &ClosureGlue) -> UnsafetyNeeded {
    if glue.returns_pointer() {
        UnsafetyNeeded::Always
    } else {
        UnsafetyNeeded::None
    }
}

/// Whether `ty` is `c_void` as bindgen writes it.
/// Whether the Rust binding of `fun` returns `!`, or where it may throw an
/// uninhabited success: C++ says it never returns and declares it to return
/// `void`, and it is a function or method whose Rust shape is ours. A
/// subclass's trait method keeps the shape every override shares.
pub(crate) fn returns_never(fun: &FuncToConvert, kind: &FnKind) -> bool {
    matches!(kind, FnKind::Function | FnKind::Method { .. })
        && matches!(fun.output.0, syn::ReturnType::Default)
        && fun.facts.attributes.never_returns()
}

fn is_c_void(ty: &Type) -> bool {
    let Type::Path(typ) = ty else { return false };
    typ.path
        .segments
        .last()
        .is_some_and(|s| s.ident == "c_void")
}

/// The glue of each signature a function pointer parameter is passed a
/// closure capturing nothing for, once per signature, and whether any
/// function pointer crosses at all.
pub fn function_pointer_glue(apis: &ApiVec<FnPhase>) -> (Vec<ClosureGlue>, bool) {
    let mut seen = HashSet::new();
    let mut any = false;
    let glue = apis
        .iter()
        .filter_map(|api| match api {
            Api::Function { analysis, .. } if analysis.ignore_reason.is_ok() => {
                Some(analysis.param_details.iter())
            }
            _ => None,
        })
        .flatten()
        .inspect(|param| any |= param.conversion.is_function_pointer())
        .filter_map(|param| param.conversion.stateless_closure_glue())
        .filter(|glue| seen.insert(glue.holder.clone()))
        .cloned()
        .collect();
    (glue, any)
}

/// The glue of each callback a `callback!` directive pairs with a context,
/// once per signature, context slot, scope and kind of destroy function.
pub fn context_closure_glue(apis: &ApiVec<FnPhase>) -> Vec<ContextGlue> {
    let mut seen = HashSet::new();
    apis.iter()
        .filter_map(|api| match api {
            Api::Function { analysis, .. } if analysis.ignore_reason.is_ok() => {
                Some(analysis.param_details.iter())
            }
            _ => None,
        })
        .flatten()
        .filter_map(|param| param.conversion.context_closure_glue())
        .filter(|glue| seen.insert(glue.pass()))
        .cloned()
        .collect()
}

/// The class template a concrete type instantiates, where it instantiates one
/// outright.
///
/// Two routes arrive at a concrete type and they carry different things. One
/// autocxx met in a signature or a typedef has bindgen's own rendering of it,
/// `root::A<u32>`, whose leading path is the template. One the user named in a
/// `concrete!` directive has only the C++ expression they wrote, and that
/// expression need not be an instantiation at all: `Outer<int>::Inner` and
/// `Outer<int>::Inner<float>` both name a type *inside* one, whose members are
/// not `Outer`'s and would not compile called on it. So such an expression
/// counts only where the `>` closing the first `<` is the end of it -
/// `A<uint32_t>` - and anything else answers `None`.
pub fn instantiated_template(
    rs_definition: Option<&crate::minisyn::Type>,
    cpp_definition: &str,
) -> Option<QualifiedName> {
    if let Some(Type::Path(typ)) = rs_definition.map(|ty| &ty.0) {
        return Some(QualifiedName::from_type_path(typ));
    }
    let (template, arguments) = cpp_definition.split_once('<')?;
    // Counted rather than matched on the last character, because an expression
    // may have several argument lists and only the first one's belongs to the
    // name in front of it. An expression this cannot make sense of - a `>`
    // inside a non-type argument, say - runs off the end and answers `None`,
    // which costs the members rather than attaching them to the wrong type.
    let mut depth = 1usize;
    for (offset, character) in arguments.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return arguments[offset + 1..]
                        .trim()
                        .is_empty()
                        .then(|| QualifiedName::new_from_cpp_name(template.trim()));
                }
            }
            _ => {}
        }
    }
    None
}

/// A member of the function value type `self_ty`, whose `std::function` has
/// `signature`. Each is a `const` member.
///
/// SAFETY: `call` is analyzed as any C++ method with these parameter and
/// return types, so it gets the reference, pointer and `unsafe` rules every
/// binding does: a `&T` argument is valid for the whole call and a raw
/// pointer makes `call` an `unsafe fn`. `convert_signature` let through only
/// returns which are valid Rust values whatever C++ hands back, scalars and
/// enums holding every value, and no reference return, so nothing `call` yields borrows from
/// the target. The receiver is shared: `operator()` is `const` and Rust holds
/// no `&mut` to the object while calling. A target which is a Rust closure is
/// reached through its own trampoline, which takes the holder by shared
/// reference, so a call re-entering Rust aliases nothing mutably. The type
/// is an opaque cxx type, neither `Send` nor `Sync`.
fn function_value_member(
    self_ty: &QualifiedName,
    signature: &FunctionValueSignature,
    member: FunctionValueMember,
    ident: crate::minisyn::Ident,
    cpp_name: CppOriginalName,
) -> Box<FuncToConvert> {
    let path = self_ty.to_type_path();
    let mut inputs: Punctuated<syn::FnArg, Comma> = Punctuated::new();
    inputs.push(parse_quote! { this: *const #path });
    let (body, output) = match member {
        FunctionValueMember::Call => {
            for (index, ty) in signature.params.iter().enumerate() {
                let arg = make_ident(format!("arg{index}"));
                inputs.push(parse_quote! { #arg: #ty });
            }
            let output: ReturnType = signature
                .ret
                .as_ref()
                .map_or_else(|| ReturnType::Default, |ty| parse_quote! { -> #ty });
            (CppFunctionBody::FunctionValueCall, output)
        }
        FunctionValueMember::IsEmpty => (
            CppFunctionBody::FunctionValueIsEmpty,
            parse_quote! { -> bool },
        ),
        FunctionValueMember::Copy => (
            CppFunctionBody::FunctionValueCopy,
            parse_quote! { -> #path },
        ),
    };
    Box::new(FuncToConvert {
        provenance: Provenance::SynthesizedOther,
        ident,
        doc_attrs: make_doc_attrs(member.doc())
            .into_iter()
            .map(Into::into)
            .collect(),
        inputs: minisynize_punctuated(inputs),
        variadic: false,
        output: output.into(),
        vis: parse_quote! { pub },
        original_name: Some(cpp_name),
        self_ty: Some(self_ty.clone()),
        synthesized_this_type: None,
        add_to_trait: None,
        synthetic_cpp: Some((body, CppFunctionKind::Method)),
        omitted_argument_form_of: None,
        function_type_params: Vec::new(),
        function_type_return: None,
        facts: FunctionFacts {
            method_kind: Some(CppMethodKind::Normal),
            ..FunctionFacts::default()
        },
    })
}

/// A function value type's `from_function_pointer`: a static member taking
/// a non-null function pointer of the signature `pointer` and returning a
/// function value holding it.
fn function_value_from_pointer(
    self_ty: &QualifiedName,
    pointer: FunctionSignature,
    ident: crate::minisyn::Ident,
    cpp_name: CppOriginalName,
) -> Box<FuncToConvert> {
    let path = self_ty.to_type_path();
    let doc =
        " A function value holding the C++ function pointer `f`, so that `call` catches what \
               it throws.\n\n # Safety\n\n `f` must be callable with any arguments of these types, \
               from any thread, for as long as the function value or a copy of it lives.";
    Box::new(FuncToConvert {
        provenance: Provenance::SynthesizedOther,
        ident,
        doc_attrs: make_doc_attrs(doc).into_iter().map(Into::into).collect(),
        inputs: {
            let inputs: Punctuated<syn::FnArg, Comma> =
                parse_quote! { f: *mut ::std::os::raw::c_void };
            minisynize_punctuated(inputs)
        },
        variadic: false,
        output: parse_quote! { -> #path },
        vis: parse_quote! { pub },
        original_name: Some(cpp_name),
        self_ty: Some(self_ty.clone()),
        synthesized_this_type: None,
        add_to_trait: None,
        synthetic_cpp: Some((
            CppFunctionBody::FunctionValueFromPointer,
            CppFunctionKind::Function,
        )),
        omitted_argument_form_of: None,
        function_type_params: vec![Some(ParamSignature {
            signature: pointer,
            passing: Passing::Value,
            function_value: true,
            non_null: true,
        })],
        function_type_return: None,
        facts: FunctionFacts {
            method_kind: Some(CppMethodKind::Static),
            ..FunctionFacts::default()
        },
    })
}

/// The members a function value type gets.
#[derive(Clone, Copy)]
enum FunctionValueMember {
    Call,
    IsEmpty,
    Copy,
}

impl FunctionValueMember {
    const ALL: [Self; 3] = [Self::Call, Self::IsEmpty, Self::Copy];

    const fn name(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::IsEmpty => "is_empty",
            Self::Copy => "copy",
        }
    }

    const fn doc(self) -> &'static str {
        match self {
            Self::Call => " Calls the `std::function` with these arguments. An empty one throws `std::bad_function_call`, which arrives as an `Err`, as does anything else its target throws.",
            Self::IsEmpty => " Whether the `std::function` holds no target, so that calling it fails.",
            Self::Copy => " A copy of the `std::function`, made by its copy constructor, which copies its target. Anything the copy throws arrives as an `Err`.",
        }
    }
}

/// One member function of a class template, as a method of a concrete
/// instantiation of that template.
///
/// The signature is bindgen's own rendering of the member's, in the shape
/// bindgen writes a method it can generate: a leading `this` pointer for a
/// non-static member, whose constness is the member's, and then the parameters.
/// Only the receiver is autocxx's to supply - bindgen reports the rest - because
/// the receiver is the one part of the signature which names the class template
/// and so names its parameters. Where the rest names the class template itself,
/// bindgen writes a marker, which stands for `instantiation`: the concrete type
/// the member is declared on, which a class deriving from it, `self_ty`, is not.
fn template_member_function(
    self_ty: &QualifiedName,
    instantiation: &QualifiedName,
    member: &TemplateMemberFunction,
    ident: crate::minisyn::Ident,
    cpp_name: &CppOriginalName,
) -> Result<Box<FuncToConvert>, ConvertErrorFromCpp> {
    let signature = member
        .signature
        .as_ref()
        .ok_or(ConvertErrorFromCpp::TemplateMemberWithDependentSignature)?;
    let operator = member.operator.as_ref();
    let special_name = match operator {
        Some(TemplateMemberOperator::Conversion {
            target_type: Some(written),
            canonical_target_type: Some(canonical),
        }) => Some(SpecialName::Conversion(ConversionTarget::new(
            written.clone(),
            canonical.clone(),
        ))),
        Some(TemplateMemberOperator::Conversion { .. }) => {
            return Err(ConvertErrorFromCpp::InstantiationMemberInexact(
                "it is a conversion operator whose target type bindgen did not report".to_string(),
            ));
        }
        Some(TemplateMemberOperator::Call) => Some(SpecialName::Call),
        Some(TemplateMemberOperator::Comparison(operator)) => {
            Some(SpecialName::Operator(CppOperator::Comparison(*operator)))
        }
        Some(TemplateMemberOperator::Overloaded(operator)) => {
            Some(SpecialName::Operator(CppOperator::Overloaded(*operator)))
        }
        None => None,
    };
    // C++ names a conversion function by its target as the class template
    // spells it, which inside the template means the template parameters.
    if matches!(special_name, Some(SpecialName::Conversion(_)))
        && signature
            .return_type
            .as_deref()
            .is_some_and(|ty| ty.contains(SELF_INSTANTIATION_MARKER))
    {
        return Err(ConvertErrorFromCpp::InstantiationMemberInexact(
            "it is a conversion operator to a type naming the class template itself, whose \
             name autocxx cannot write for the instantiation"
                .to_string(),
        ));
    }
    let is_static = matches!(member.kind, CppMethodKind::Static);
    // A postfix operator's `int` only tells it from the prefix form, and the
    // call passes it.
    let postfix = signature.arguments.len() == 1
        && matches!(
            operator,
            Some(TemplateMemberOperator::Overloaded(operator)) if is_postfix(*operator)
        );
    let arguments = &signature.arguments[..signature.arguments.len() - usize::from(postfix)];
    let mut inputs: Punctuated<syn::FnArg, Comma> = Punctuated::new();
    if !is_static {
        let path = self_ty.to_type_path();
        inputs.push(if member.is_const {
            parse_quote! { this: *const #path }
        } else {
            parse_quote! { this: *mut #path }
        });
    }
    let mut self_instantiation = SelfInstantiation(instantiation.to_type_path());
    for argument in arguments {
        let mut argument = syn::parse_str::<syn::FnArg>(argument)
            .map_err(|_| ConvertErrorFromCpp::TemplateMemberSignatureNotRust(argument.clone()))?;
        self_instantiation.visit_fn_arg_mut(&mut argument);
        inputs.push(argument);
    }
    let output = match &signature.return_type {
        None => ReturnType::Default,
        Some(text) => {
            let mut ty = syn::parse_str::<Type>(text)
                .map_err(|_| ConvertErrorFromCpp::TemplateMemberSignatureNotRust(text.clone()))?;
            self_instantiation.visit_type_mut(&mut ty);
            parse_quote! { -> #ty }
        }
    };
    Ok(Box::new(FuncToConvert {
        provenance: Provenance::SynthesizedOther,
        ident,
        doc_attrs: Vec::new(),
        inputs: minisynize_punctuated(inputs),
        variadic: signature.is_variadic,
        output: output.into(),
        vis: parse_quote! { pub },
        original_name: Some(cpp_name.clone()),
        // Set for every member, not only the static ones: for the rest the
        // `this` parameter above answers the same question, and
        // `analyze_foreign_fn` prefers it.
        self_ty: Some(self_ty.clone()),
        synthesized_this_type: None,
        add_to_trait: None,
        // Through a pointer typed with the declaration the class template
        // makes, so that a specialization declaring the member otherwise
        // fails to compile: a call by name would convert.
        synthetic_cpp: Some((
            CppFunctionBody::InstantiationMemberCall {
                class: self_ty.clone(),
                method: template_member_cpp_name(member, cpp_name),
                is_static,
                signature: None,
                by_name: false,
                postfix,
            },
            if is_static {
                CppFunctionKind::Function
            } else {
                CppFunctionKind::Method
            },
        )),
        omitted_argument_form_of: None,
        function_type_params: Vec::new(),
        function_type_return: None,
        facts: FunctionFacts {
            virtualness: match member.kind {
                CppMethodKind::Virtual { pure_virtual: true } => Some(Virtualness::PureVirtual),
                CppMethodKind::Virtual {
                    pure_virtual: false,
                } => Some(Virtualness::Virtual),
                _ => None,
            },
            special_member: member.special_member,
            method_kind: Some(member.kind),
            is_deleted: member.explicitness,
            attributes: member.attributes.clone(),
            object: ObjectParameter {
                // A class may declare both qualifications of one name, and the shim
                // would call whichever the lvalue it holds selects.
                ref_qualifier: member.ref_qualifier.into(),
                is_volatile: member.is_volatile,
                explicit_object: member.explicit_object,
            },
            // bindgen reports a class template's members through a callback of its
            // own, which carries no exception specification. Nothing reads this
            // today: a member bound from that callback reaches `analyze_and_add`,
            // which generates no subclass override.
            exception_specification: ExceptionSpecification::None,
            is_consteval: member.is_consteval,
            special_name,
            calling_convention: member.calling_convention.clone(),
            defaulted_parameters: member.defaulted_parameters,
            // By input, the receiver's first.
            cpp_param_names: (!is_static)
                .then_some(None)
                .into_iter()
                .chain(member.parameter_names.iter().cloned())
                .collect(),
            ..FunctionFacts::default()
        },
    }))
}

/// The marker bindgen writes in a class template member's signature where it
/// names the class template itself.
const SELF_INSTANTIATION_MARKER: &str = "__bindgen_marker_SelfInstantiation";

/// Puts an instantiation in place of each [`SELF_INSTANTIATION_MARKER`].
struct SelfInstantiation(syn::TypePath);

impl VisitMut for SelfInstantiation {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(path) = ty {
            if path.qself.is_none() && path.path.is_ident(SELF_INSTANTIATION_MARKER) {
                *ty = Type::Path(self.0.clone());
                return;
            }
        }
        visit_type_mut(self, ty);
    }
}

/// The name C++ calls a class template's member by, which for an operator is
/// not the identifier bindgen reported it under.
fn template_member_cpp_name(
    member: &TemplateMemberFunction,
    cpp_name: &CppOriginalName,
) -> CppEffectiveName {
    match &member.operator {
        Some(TemplateMemberOperator::Call) => CppEffectiveName::of_call_operator(),
        Some(TemplateMemberOperator::Comparison(operator)) => {
            CppEffectiveName::of_operator(CppOperator::Comparison(*operator))
        }
        Some(TemplateMemberOperator::Overloaded(operator)) => {
            CppEffectiveName::of_operator(CppOperator::Overloaded(*operator))
        }
        Some(TemplateMemberOperator::Conversion {
            canonical_target_type: Some(target),
            ..
        }) => conversion_names::operator_spelling_of(target).map_or_else(
            || cpp_name.to_effective_name(),
            |target| CppEffectiveName::of_conversion_function(&target),
        ),
        Some(TemplateMemberOperator::Conversion { .. }) | None => cpp_name.to_effective_name(),
    }
}

/// The Rust names of one class template's members; see
/// [`template_member_rust_names`].
struct TemplateMemberRustNames {
    /// By position, `None` where the member gets no binding.
    names: Vec<Option<String>>,
    /// The positions of the comparison operators withheld because an
    /// ordinary member has their name.
    withheld: HashSet<usize>,
}

/// The name each member of a class template with an identifier in `idents`
/// asks for in Rust before the overload tracker numbers it, as
/// [`FnAnalyzer::build_operator_rust_names`] names those of a class: every
/// ordinary member keeps its name, a call operator takes the first free one
/// of `call`'s, and a comparison operator whose name a member has is withheld.
fn template_member_rust_names(
    members: &[TemplateMemberFunction],
    idents: &[Option<String>],
) -> TemplateMemberRustNames {
    let mut names: Vec<Option<String>> = members
        .iter()
        .zip(idents)
        .map(|(member, ident)| {
            let cpp_name = CppOriginalName::from_template_member_function_name(&member.name);
            ident
                .as_ref()
                .map(|ident| ideal_rust_name(ident.clone(), Some(&cpp_name)))
        })
        .collect();
    let requested: Vec<String> = members
        .iter()
        .zip(&names)
        .filter(|(member, _)| member.operator.is_none())
        .filter_map(|(_, name)| name.clone())
        .collect();
    let mut taken = OperatorNames::past(&names_given_to(&requested));
    let mut withheld = HashSet::new();
    let conversion_names = conversion_names::conversion_names(members.iter().filter_map(
        |member| match &member.operator {
            Some(TemplateMemberOperator::Conversion {
                target_type: Some(target),
                ..
            }) => Some(target.as_str()),
            _ => None,
        },
    ));
    for (index, member) in members.iter().enumerate() {
        let Some(name) = names.get_mut(index).and_then(Option::as_mut) else {
            continue;
        };
        match &member.operator {
            Some(TemplateMemberOperator::Call) => {
                *name = taken.allocate(CALL_OPERATOR_RUST_NAME);
            }
            Some(TemplateMemberOperator::Comparison(operator)) => {
                let stem = comparison_operator_rust_name(*operator);
                if taken.member_holds(stem) {
                    withheld.insert(index);
                }
                *name = taken.allocate(stem);
            }
            Some(TemplateMemberOperator::Overloaded(operator)) => {
                let stem = overloaded_operator_rust_name(*operator);
                if taken.member_holds(stem) {
                    withheld.insert(index);
                }
                *name = taken.allocate(stem);
            }
            Some(TemplateMemberOperator::Conversion {
                target_type: Some(target),
                ..
            }) => {
                if let Some(stem) = conversion_names.get(target.as_str()) {
                    *name = taken.allocate(stem);
                }
            }
            Some(TemplateMemberOperator::Conversion { .. }) | None => {}
        }
    }
    TemplateMemberRustNames { names, withheld }
}

/// A note for each public using-declaration in a class which brought nothing
/// into it and which `answered` holds no import or note for: one inheriting
/// constructors, one naming an overload set, a data member, a static member
/// function, a member type or a member function template, and one the chain of
/// using-declarations cannot be followed through. A name a `block_functions!`
/// directive withheld on the base gets none.
fn unanswered_using_notes(
    apis: &ApiVec<FnPrePhase1>,
    usings: &UsingIndex,
    answered: &HashSet<(QualifiedName, String)>,
) -> Vec<MemberNote> {
    let spellings = cpp_spellings_of_classes(apis);
    let spelling = |class: &QualifiedName| {
        spellings
            .get(class)
            .cloned()
            .unwrap_or_else(|| class.to_cpp_name())
    };
    let classes: Vec<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, .. } => Some(&name.name),
            _ => None,
        })
        .collect();
    // A class template's using-declarations are noted on its `instantiable!`
    // instantiations: see `add_instantiation_using_notes`.
    let templates: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct { name, analysis, .. } if analysis.num_generics > 0 => Some(&name.name),
            _ => None,
        })
        .collect();
    // The classes `add_field_accessors` gives the accessors of the members
    // using-declarations make public.
    let accessor_classes: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Struct {
                name,
                analysis: PodAnalysis {
                    num_generics: 0, ..
                },
                ..
            } => Some(&name.name),
            _ => None,
        })
        .collect();
    let types: HashSet<&QualifiedName> = apis
        .iter()
        .filter(|api| {
            matches!(
                api,
                Api::Struct { .. }
                    | Api::Enum { .. }
                    | Api::Typedef { .. }
                    | Api::OpaqueTypedef { .. }
                    | Api::ForwardDeclaration { .. }
                    | Api::ConcreteType { .. }
            )
        })
        .map(Api::name)
        .collect();
    // The enumerations generated, their names being ones cxx takes.
    let enumerations: HashSet<&QualifiedName> = apis
        .iter()
        .filter_map(|api| match api {
            Api::Enum { name, .. } if check_type_name(name).is_ok() => Some(&name.name),
            _ => None,
        })
        .collect();
    let mut notes = Vec::new();
    for &class in classes.iter().filter(|class| !templates.contains(*class)) {
        notes.extend(enumerator_notes(class, usings, &enumerations));
        // Two using-declarations of one name in a class get one note.
        let mut noted = HashSet::new();
        for using in usings.in_class(class) {
            // One naming a member of an instantiation is bound or noted with
            // the members inherited from it: see
            // `add_instantiation_using_notes`.
            if !matches!(using.visibility, CppVisibility::Public)
                || using.specialization.is_some()
                || answered.contains(&(class.clone(), using.name.clone()))
                || !noted.insert(using.name.as_str())
            {
                continue;
            }
            let base = using
                .source_scope
                .as_ref()
                .map_or_else(|| "its base".to_string(), spelling);
            // Inherited constructors are given, or noted, with the
            // constructors: see `add_inherited_constructors`.
            if usings.introduces(class, using) == Introduces::Constructors {
                continue;
            }
            // A member type is re-exported: see `using_reexports`.
            if let Some(import) = usings
                .member_types_of(class)
                .iter()
                .find(|import| import.name == using.name)
            {
                if !import.target_is_public {
                    notes.push(MemberNote::on_member(
                        class.clone(),
                        using.name.clone(),
                        Some(CppOriginalName::from_data_member_name(&using.name)),
                        ConvertErrorFromCpp::UsingDeclaredNonPublicType { base },
                    ));
                    continue;
                }
                if types.contains(&import.target) {
                    continue;
                }
            }
            // An enumerator is an associated constant, or noted: see
            // `enumerator_notes`.
            if usings
                .enumerators_of(class)
                .iter()
                .any(|import| import.enumerator.as_deref() == Some(using.name.as_str()))
            {
                continue;
            }
            // A static data member gets accessors or a refusal on the class:
            // see `static_member_apis`. So does one which is not public where
            // it is declared, on a class which gets accessors: see
            // `add_field_accessors`.
            if usings.data_members_of(class).iter().any(|import| {
                import.name == using.name
                    && (import.member.is_static
                        || (!import.member.is_public && accessor_classes.contains(class)))
            }) {
                continue;
            }
            let mut members = 0usize;
            let mut blocked = false;
            // The first member's own names, which an operator's note needs:
            // its C++ spelling is no identifier.
            let mut first = None;
            for api in apis.iter() {
                if let Api::Function {
                    name,
                    fun,
                    analysis:
                        FnAnalysis {
                            kind: FnKind::Method { impl_for, .. },
                            ignore_reason,
                            ..
                        },
                } = api
                {
                    if Some(impl_for) == using.source_scope.as_ref()
                        && using_declaration_names(&using.name, name, fun)
                    {
                        members += 1;
                        first = first.or_else(|| {
                            name.cpp_name_if_present().map(|cpp_name| {
                                (name.name.get_final_item().to_string(), cpp_name.clone())
                            })
                        });
                        blocked |= matches!(
                            ignore_reason,
                            Err(ConvertErrorWithContext(
                                ConvertErrorFromCpp::FunctionBlocked,
                                _
                            ))
                        );
                    }
                }
            }
            // The base takes the name by a using-declaration of its own, which
            // the chain could not be followed through.
            let chained = using.source_scope.as_ref().is_some_and(|base| {
                classes.contains(&base) && usings.class_declares(base, &using.name)
            });
            let err = match members {
                _ if blocked => {
                    pass_over(
                        &format_args!("{}::{}", class.to_cpp_name(), using.name),
                        Quiet::BlockedMembers,
                    );
                    continue;
                }
                _ if chained => ConvertErrorFromCpp::UsingDeclarationNotFollowed { base },
                0 => ConvertErrorFromCpp::UsingDeclaredNonFunction { base },
                _ => ConvertErrorFromCpp::UsingDeclarationNotFollowed { base },
            };
            let (ident, cpp_name) = first.unwrap_or_else(|| {
                (
                    using.name.clone(),
                    CppOriginalName::from_data_member_name(&using.name),
                )
            });
            notes.push(MemberNote::on_member(
                class.clone(),
                ident,
                Some(cpp_name),
                err,
            ));
        }
    }
    notes
}

/// The note for each public declaration written in `class` whose enumerators
/// get no associated constant of it: see `using_reexports`. One naming an
/// enumerator of a class template instantiation is noted with the members
/// inherited from it.
fn enumerator_notes(
    class: &QualifiedName,
    usings: &UsingIndex,
    enumerations: &HashSet<&QualifiedName>,
) -> Vec<MemberNote> {
    let mut notes = Vec::new();
    let mut noted = HashSet::new();
    for import in usings.enumerators_of(class) {
        if !matches!(import.visibility, CppVisibility::Public)
            || import.enumerator.as_ref().is_some_and(|enumerator| {
                usings
                    .in_class(class)
                    .iter()
                    .any(|using| using.name == *enumerator && using.specialization.is_some())
            })
        {
            continue;
        }
        // One code outside cannot name is bound through bindgen's type.
        let generated = import.enumeration.as_ref().filter(|enumeration| {
            enumerations.contains(enumeration)
                || (!import.enumeration_is_public && !import.enumerators.is_empty())
        });
        // bindgen names an unnamed enumeration after its scope, and its
        // enumerators' constants after the scope too.
        let unnamed_constant = import
            .enumeration
            .as_ref()
            .and_then(|enumeration| {
                enumeration
                    .get_final_item()
                    .split_once("__bindgen_ty_")
                    .map(|(scope, _)| scope.to_string())
            })
            .zip(import.enumerator.as_ref())
            .map(|(scope, enumerator)| format!("{scope}_{enumerator}"));
        let why = match (generated, &import.written) {
            (Some(_), _) => continue,
            (None, Some(written)) if import.enumeration.is_none() => format!(
                "lookup of `{written}` found no enumeration autocxx follows: the name is \
                 qualified by a template specialization, or declared only by a base which \
                 depends on a template parameter"
            ),
            (None, _) => unnamed_constant.map_or_else(
                || "autocxx did not generate their enumeration".to_string(),
                |constant| {
                    format!(
                        "their enumeration has no name, and autocxx binds an unnamed \
                         enumeration's enumerators only as the constants a `generate!` \
                         directive names, here `{constant}`"
                    )
                },
            ),
        };
        // The enumerator a using-declaration names, or the enumeration a
        // using-enum-declaration names, as written.
        let Some(ident) = import.enumerator.clone().or_else(|| {
            import
                .written
                .as_ref()
                .and_then(|written| written.rsplit("::").next())
                .map(ToString::to_string)
        }) else {
            pass_over(
                &format_args!(
                    "a declaration in {} bringing in enumerators",
                    class.to_cpp_name()
                ),
                Quiet::Unnamed,
            );
            continue;
        };
        if noted.insert(ident.clone()) {
            let cpp_name = CppOriginalName::from_data_member_name(&ident);
            notes.push(MemberNote::on_member(
                class.clone(),
                ident,
                Some(cpp_name),
                ConvertErrorFromCpp::UsingDeclaredEnumeratorsLeftOut { why },
            ));
        }
    }
    notes
}

/// Each class by the C++ spelling of its name, which is what a shim's cast to
/// it has to write. Taken here rather than left to codegen because codegen's
/// name map holds only the classes which survive garbage collection, and a
/// base nobody asked for does not; its fallback is bindgen's flattened
/// identifier, which names nothing in C++. A class bindgen reported no name for
/// is absent altogether: it is one C++ hid - a private nested class, say -
/// whose public members stay callable on a derived object that nothing outside
/// may cast.
fn cpp_spellings_of_classes<P: AnalysisPhase>(apis: &ApiVec<P>) -> HashMap<&QualifiedName, String> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Struct { name, .. } => name.cpp_name_if_present().map(|cpp_name| {
                (
                    &name.name,
                    name.name
                        .get_namespace()
                        .name_of(cpp_name.for_original_name_map())
                        .written(),
                )
            }),
            _ => None,
        })
        .collect()
}

/// The receiver a member function takes, as far as hiding is concerned.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HidingReceiver {
    /// A static member, or one whose `this` could not be read.
    None,
    Instance {
        mutability: ReceiverMutability,
        is_volatile: bool,
    },
}

/// What of a member function decides whether it hides another of its name:
/// C++ hides a member a using-declaration brings in behind an own member with
/// the same parameter-type-list, cv-qualifier and ref-qualifier.
struct HidingKey {
    params: usize,
    /// `None` where a parameter did not convert.
    param_types: Option<Vec<ParamIdentity>>,
    variadic: bool,
    receiver: HidingReceiver,
    ref_qualifier: CppRefQualifier,
    /// A C++23 explicit object member function, whose object parameter bindgen
    /// reports as an ordinary one: nothing above is known of it.
    explicit_object: bool,
}

impl HidingKey {
    fn of(fun: &FuncToConvert, analysis: &FnAnalysis, types: &GeneratedTypes) -> Self {
        let this = fun.inputs.first().and_then(|arg| match &arg.0 {
            syn::FnArg::Typed(pt) => match (pt.pat.as_ref(), pt.ty.as_ref()) {
                (syn::Pat::Ident(pp), Type::Ptr(ptr)) if pp.ident == "this" => {
                    Some(HidingReceiver::Instance {
                        mutability: if ptr_is_mut(&ptr.mutability) {
                            ReceiverMutability::Mutable
                        } else {
                            ReceiverMutability::Const
                        },
                        is_volatile: fun.facts.object.is_volatile,
                    })
                }
                _ => None,
            },
            syn::FnArg::Receiver(_) => None,
        });
        let receiver = match fun.facts.method_kind {
            Some(CppMethodKind::Static) => HidingReceiver::None,
            _ => this.unwrap_or(HidingReceiver::None),
        };
        Self {
            params: fun.inputs.len() - usize::from(this.is_some()),
            param_types: ParamIdentity::of_declaration(fun, analysis, types),
            variadic: fun.variadic,
            receiver,
            ref_qualifier: fun.facts.object.ref_qualifier,
            explicit_object: fun.facts.object.explicit_object,
        }
    }

    /// Whether this member provably cannot hide `other`. A static member's
    /// object parameter corresponds to any. A missing ref-qualifier may be one
    /// the mangled name did not reveal. Neither proves anything.
    fn cannot_hide(&self, other: &Self) -> bool {
        !self.explicit_object
            && (self.params != other.params
                || self.variadic != other.variadic
                || (!matches!(self.receiver, HidingReceiver::None)
                    && !matches!(other.receiver, HidingReceiver::None)
                    && self.receiver != other.receiver)
                || matches!(
                    (self.ref_qualifier, other.ref_qualifier),
                    (CppRefQualifier::LValue, CppRefQualifier::RValue)
                        | (CppRefQualifier::RValue, CppRefQualifier::LValue)
                )
                || self
                    .param_types
                    .iter()
                    .zip(other.param_types.iter())
                    .any(|(mine, theirs)| {
                        mine.iter()
                            .zip(theirs.iter())
                            .any(|(mine, theirs)| mine.differs_from(theirs))
                    }))
    }

    const fn receiver_mutability(&self) -> Option<ReceiverMutability> {
        match self.receiver {
            HidingReceiver::None => None,
            HidingReceiver::Instance { mutability, .. } => Some(mutability),
        }
    }
}

/// One member of a set a using-declaration brings in, with what
/// [`FnAnalyzer::route_family_member`] asks of its family.
struct FamilyMember<'a> {
    name: &'a ApiName,
    fun: &'a FuncToConvert,
    analysis: &'a FnAnalysis,
    base: &'a QualifiedName,
    base_spelling: &'a String,
    family: &'a OverloadFamily,
    arity: Option<&'a FamilyArities>,
}

/// What becomes of one member of a set a using-declaration brings in.
enum FamilyRoute<'s> {
    /// Imported: through the base with this receiver and call, or by name.
    Imported(Option<(ReceiverMutability, BaseCall<'s>)>),
    /// Left out, for this reason.
    LeftOut(String),
    /// Listed among what the family leaves out already.
    Listed,
}

/// What one importer's note says of an overload set its using-declaration
/// brings in: see [`FnAnalyzer::add_using_declared_families`].
struct PendingFamilyNote {
    /// The bindgen identifier of a member of the set.
    ident: String,
    /// That member's C++ name, where bindgen reported it.
    cpp_name: Option<CppOriginalName>,
    /// The base's C++ spelling.
    base: String,
    /// Each member left out, with why.
    left_out: Vec<String>,
}

/// Whether a call by name passing a member's number of arguments reaches it
/// among the declarations of its name in its class.
enum FamilyCallByName {
    /// No other declaration accepts that many.
    Unique,
    /// Another one does.
    Shared,
    /// A member function template of the name could take any call.
    Template,
}

/// How many arguments each declaration of one name in one class accepts, and
/// whether a member function template shares the name.
#[derive(Default)]
struct FamilyArities {
    accepted: Vec<RangeInclusive<usize>>,
    template: bool,
}

impl FamilyArities {
    fn taking(&self, count: usize) -> FamilyCallByName {
        if self.template {
            FamilyCallByName::Template
        } else if self
            .accepted
            .iter()
            .filter(|range| range.contains(&count))
            .count()
            == 1
        {
            FamilyCallByName::Unique
        } else {
            FamilyCallByName::Shared
        }
    }
}

/// [`FamilyArities`] of each name a class declares several member functions
/// of: every declaration counted, whatever its access, deleted and static
/// ones too, since C++ resolves the call before it asks about either.
fn family_arities(
    apis: &ApiVec<FnPrePhase1>,
    members_named: &HashMap<(QualifiedName, String), usize>,
) -> HashMap<(QualifiedName, String), FamilyArities> {
    let mut arities: HashMap<(QualifiedName, String), FamilyArities> = HashMap::new();
    for api in apis.iter() {
        let Api::Function {
            name,
            fun,
            analysis:
                FnAnalysis {
                    kind: FnKind::Method { impl_for, .. },
                    ..
                },
        } = api
        else {
            continue;
        };
        let key = (impl_for.clone(), signature_check::member_key(name, fun));
        if !matches!(fun.provenance, Provenance::Bindgen)
            || members_named.get(&key).is_none_or(|count| *count < 2)
        {
            continue;
        }
        arities
            .entry(key)
            .or_default()
            .accepted
            .push(arguments_accepted(fun));
    }
    arities
}

/// How a static member a `using Base::foo;` brings in is called on the
/// importer: see [`FnAnalyzer::static_import_call`].
#[derive(Clone, Debug)]
pub struct StaticImport {
    /// The class declaring the member.
    pub(super) base: QualifiedName,
    /// Through a pointer typed with its declaration, not by name.
    pub(super) exact: bool,
    /// Lookup of the name in the importer finds `base`'s declarations of it
    /// and nothing else.
    pub(super) alone: bool,
}

/// How an import's shim calls the base member: by name, or through a pointer
/// to member of the member's own type, which an overload set needs. The
/// pointer's address is taken on the base, or with `NamedOnImporter` on the
/// importer, whose C++ spelling it carries and whose using-declaration may
/// make a `protected` member public.
#[derive(Clone, Copy)]
enum BaseCall<'s> {
    ByName,
    ThroughTypedPointer,
    NamedOnImporter(&'s str),
}

/// The base class member `fun`, as a function reached through a derived class
/// which inherits it, or which named it in a `using Base::foo;`.
///
/// The receiver becomes the derived class and the call is forced through a C++
/// shim of our own. It has to be: the member belongs to the base, so cxx would
/// declare it by taking the address of `&Derived::foo`, whose type in C++ is
/// pointer-to-member-of-*Base* and does not match - and the base may be
/// private, which makes even naming it from outside an error. Letting C++
/// make the call is also what gets the `this` adjustment right for a base
/// which does not sit at offset zero within the derived class.
///
/// `through_base` names the base to make the call through - its name, the C++
/// spelling the cast writes, the receiver's constness and how the call names
/// the member - for a caller which wants the member settled rather than looked
/// up on the receiver: see [`CppFunctionBody::BaseClassMethodCall`] and
/// [`CppFunctionBody::InheritedOverloadCall`]. A `using Base::foo;` passes
/// `None` unless the importer declares the name too, since the point of one
/// may be a base, or a member, which the shim is not allowed to name.
fn import_member_into(
    importer: &QualifiedName,
    visibility: CppVisibility,
    base_method: &ApiName,
    fun: &FuncToConvert,
    through_base: Option<(&QualifiedName, &str, &ReceiverMutability, BaseCall<'_>)>,
) -> (ApiName, Box<FuncToConvert>) {
    // The importer's name in front of the base method's whole bindgen name,
    // which already names the base: this only has to be unique and to be an
    // identifier, because the Rust name comes from the C++ name below.
    let name = ApiName::new_with_cpp_name(
        importer.get_namespace(),
        make_ident(generated_names::member_item(
            importer.get_final_item(),
            base_method.name.get_final_item(),
        )),
        base_method.cpp_name_if_present().cloned(),
    );
    let method = if fun.facts.is_call_operator() {
        CppEffectiveName::of_call_operator()
    } else if let Some(operator) = fun.facts.operator() {
        CppEffectiveName::of_operator(operator)
    } else if let Some(target) = fun
        .facts
        .conversion_target()
        .and_then(|target| target.operator_spelling().ok())
    {
        CppEffectiveName::of_conversion_function(&target)
    } else {
        base_method.cpp_name()
    };
    let mut fun = fun.clone();
    fun.provenance = Provenance::SynthesizedOther;
    // The access the declaration gives it, not the access it has on the base:
    // widening a `protected` member is one of the things a using-declaration
    // is for, and the member is only reachable at all because of this one.
    fun.facts.cpp_vis = visibility;
    fun.self_ty = Some(importer.clone());
    fun.synthesized_this_type = Some(importer.clone());
    // A member of the base, so this overrides nothing and is no special
    // member of the importer either.
    fun.facts.virtualness = None;
    fun.facts.special_member = None;
    // A data member's accessor reads or writes it on the importer as it is,
    // and a static member is called on the importer as one of its own.
    if accessed_member(&fun).is_some() {
        return (name, Box::new(fun));
    }
    if matches!(fun.facts.method_kind, Some(CppMethodKind::Static)) {
        fun.synthesized_this_type = None;
        return (name, Box::new(fun));
    }
    // A postfix operator is called with the `int` its parameters no longer
    // list, and one withheld stays withheld.
    if let Some((CppFunctionBody::OperatorCall { call, .. }, _)) = &mut fun.synthetic_cpp {
        if let OperatorCall::Member { base } = call {
            // Named on the importer where it may be protected on the base.
            *base = through_base.map(|(_, base_cpp_spelling, receiver_mutability, call)| {
                let class = match call {
                    BaseCall::NamedOnImporter(importer_spelling) => importer_spelling,
                    BaseCall::ByName | BaseCall::ThroughTypedPointer => base_cpp_spelling,
                };
                (ClangSpelling::new(class.to_string()), *receiver_mutability)
            });
        }
        return (name, Box::new(fun));
    }
    fun.synthetic_cpp = Some((
        match through_base {
            Some((base, base_cpp_spelling, receiver_mutability, BaseCall::ByName)) => {
                CppFunctionBody::BaseClassMethodCall {
                    base: base.clone(),
                    base_cpp_spelling: ClangSpelling::new(base_cpp_spelling.to_string()),
                    method,
                    receiver_mutability: *receiver_mutability,
                    named_through: None,
                }
            }
            Some((
                base,
                base_cpp_spelling,
                receiver_mutability,
                call @ (BaseCall::ThroughTypedPointer | BaseCall::NamedOnImporter(_)),
            )) => CppFunctionBody::InheritedOverloadCall {
                base: base.clone(),
                base_cpp_spelling: ClangSpelling::new(base_cpp_spelling.to_string()),
                method,
                receiver_mutability: *receiver_mutability,
                signature: None,
                postfix: false,
                named_through: match call {
                    BaseCall::NamedOnImporter(spelling) => {
                        Some((importer.clone(), ClangSpelling::new(spelling.to_string())))
                    }
                    BaseCall::ByName | BaseCall::ThroughTypedPointer => None,
                },
            },
            None => CppFunctionBody::FunctionCall(Namespace::new(), method),
        },
        CppFunctionKind::Method,
    ));
    (name, Box::new(fun))
}

/// The name a function would like in Rust, before the overload tracker numbers
/// it: the C++ name, unless the identifier bindgen chose ends in an underscore
/// which the C++ name does not.
///
/// bindgen may have mangled the name either because it is not valid Rust syntax
/// (a keyword like `async`, which it makes `async_`) or because it is an
/// overload (which it numbers). The former is respected and the latter is not,
/// since overloads are numbered here instead - and the two are told apart by
/// the trailing underscore. A C++ name ending in an underscore of its own
/// (`foo_`, or a constructor of `Range_`, which bindgen calls `Range__Range_`)
/// says nothing about keywords and is taken as it is. Cases:
/// ```text
///   function, IRN=foo,    CN=<none>                    output: foo    case 1
///   function, IRN=move_,  CN=move   (keyword problem)  output: move_  case 2
///   function, IRN=foo1,   CN=foo    (overload)         output: foo    case 3
///   method,   IRN=A_foo,  CN=foo                       output: foo    case 4
///   method,   IRN=A_move, CN=move   (keyword problem)  output: move_  case 5
///   method,   IRN=A_foo1, CN=foo    (overload)         output: foo    case 6
///   method,   IRN=A_foo_, CN=foo_                      output: foo_   case 4
/// ```
///
/// Shared by the three places which have to agree about it: the pass which
/// reserves the names real functions will want, the analysis which assigns
/// them, and the synthesis of a class template's members, whose refused members
/// get a name from here without being analyzed at all.
fn ideal_rust_name(
    initial_rust_name: String,
    cpp_original_name: Option<&CppOriginalName>,
) -> String {
    match cpp_original_name {
        None => initial_rust_name, // case 1
        Some(cpp_original_name) => {
            if initial_rust_name.ends_with('_')
                && !cpp_original_name.for_validation().ends_with('_')
            {
                initial_rust_name // case 2
            } else if validate_ident_ok_for_rust(cpp_original_name).is_err() {
                format!("{}_", cpp_original_name.to_string_for_rust_name()) // case 5
            } else {
                cpp_original_name.to_string_for_rust_name() // cases 3, 4, 6
            }
        }
    }
}

/// Why no Rust subclass may override this operator, for one autocxx would have
/// to declare in the C++ peer class under a name it does not write.
fn operator_override_refusal(fun: &FuncToConvert) -> Option<ConvertErrorFromCpp> {
    if fun.facts.conversion_target().is_some() {
        Some(ConvertErrorFromCpp::OverrideOfConversionOperator)
    } else if fun.facts.is_call_operator() {
        Some(ConvertErrorFromCpp::OverrideOfCallOperator)
    } else if let Some(operator) = fun.facts.operator() {
        Some(match operator {
            CppOperator::Comparison(_) => ConvertErrorFromCpp::OverrideOfComparisonOperator,
            CppOperator::Overloaded(_) => ConvertErrorFromCpp::OverrideOfOperator,
        })
    } else {
        // An override would receive or return the callable itself, which
        // crosses only into and out of calls Rust makes.
        let function_types = || {
            fun.function_type_params
                .iter()
                .flatten()
                .chain(&fun.function_type_return)
        };
        if function_types().any(|function_type| function_type.signature.is_closure_target()) {
            Some(ConvertErrorFromCpp::OverrideWithFunctionType(
                "std::function",
            ))
        } else if function_types().any(|function_type| {
            function_type.signature.pointer.is_some() && function_type.passing == Passing::Value
        }) {
            Some(ConvertErrorFromCpp::OverrideWithFunctionType(
                "function pointer",
            ))
        } else {
            None
        }
    }
}

/// Record the key of a member filed as an item of its own.
fn give_member_item(names: &mut NameIndex, name: &ApiName) {
    let entry = Entry::from_cpp(
        Kind::Method,
        Phase::Functions,
        name.name.get_final_item(),
        name.cpp_name_if_present()
            .map(CppOriginalName::for_validation),
    );
    names.give(
        &Scope::Items(name.name.get_namespace().clone()),
        name.name.get_final_item(),
        entry,
    );
}

/// The names the overload tracker gives members requesting `requested`, in
/// that order: the first of each name keeps it, and each later one takes the
/// next numbered form no member requests.
fn names_given_to(requested: &[String]) -> HashSet<String> {
    let scope = OperatorNames::scope();
    let mut index = NameIndex::default();
    for name in requested {
        index.reserve(&scope, name, OperatorNames::member(name));
    }
    let mut tracker = OverloadTracker::default();
    requested
        .iter()
        .map(|name| tracker.get_name(&mut index, &scope, name.clone(), None).0)
        .collect()
}

/// The names of one class's operators: each the first free form of its stem
/// past the names the class's other members hold and the operators named
/// before it.
struct OperatorNames {
    index: NameIndex,
}

impl OperatorNames {
    /// The one scope of the index: the class's members.
    fn scope() -> Scope {
        Scope::Members(Namespace::new(), String::new())
    }

    fn member(name: &str) -> Entry {
        Entry::from_cpp(Kind::Method, Phase::Functions, name, Some(name))
    }

    /// Past `members`, the names the class's other members hold.
    fn past<'n>(members: impl IntoIterator<Item = &'n String>) -> Self {
        let mut index = NameIndex::default();
        for name in members {
            index.give(&Self::scope(), name, Self::member(name));
        }
        Self { index }
    }

    /// Whether one of the other members holds `stem`, not an operator.
    fn member_holds(&self, stem: &str) -> bool {
        self.index
            .entry(&Self::scope(), stem)
            .is_some_and(|entry| entry.origin > Origin::Generated)
    }

    /// The first free form of `stem`, which no later operator gets.
    fn allocate(&mut self, stem: &str) -> String {
        self.index.allocate(
            &Self::scope(),
            stem,
            Entry::generated(Kind::Method, Phase::Functions),
        )
    }
}

/// Whether a using-declaration naming `declared` brings in this member of the
/// base: a member function it names, or an accessor of a data member it names.
fn using_declaration_reaches(declared: &str, name: &ApiName, fun: &FuncToConvert) -> bool {
    accessed_member(fun).map_or_else(
        || using_declaration_names(declared, name, fun),
        |member| member == declared,
    )
}

/// A constructor bindgen reported, or one a class inherited, with whether a
/// class deriving from its class may inherit it.
struct ReportedConstructor<'a> {
    fun: &'a FuncToConvert,
    inheritable: bool,
}

/// What deciding which constructors a class inherits draws on.
struct ConstructorFacts<'f> {
    /// By class: its own constructors and those it inherits, as candidates
    /// for overload resolution, whether bound or not.
    constructors: HashMap<QualifiedName, Vec<ReportedConstructor<'f>>>,
    spellings: HashMap<&'f QualifiedName, String>,
    /// The classes which inherit a constructor template.
    templated: HashSet<QualifiedName>,
    /// Each typedef's Rust name and what it names.
    typedefs: Vec<(String, proc_macro2::TokenStream)>,
}

impl ConstructorFacts<'_> {
    /// Whether `class` declares or inherits a constructor template.
    fn has_constructor_template(&self, analyzer: &FnAnalyzer, class: &QualifiedName) -> bool {
        self.templated.contains(class)
            || analyzer
                .parse_callback_results
                .member_function_templates(class)
                .iter()
                .any(|template| template.kind == CppMethodKind::Constructor)
    }

    /// How many arguments each constructor of `class` but its copy and move
    /// constructors accepts, whatever its access: every count, where one is
    /// a template.
    fn candidate_arguments(
        &self,
        analyzer: &FnAnalyzer,
        class: &QualifiedName,
    ) -> Vec<RangeInclusive<usize>> {
        if self.has_constructor_template(analyzer, class) {
            let every_count = 0..=usize::MAX;
            return vec![every_count];
        }
        self.constructors
            .get(class)
            .into_iter()
            .flatten()
            .filter(|constructor| is_candidate(constructor.fun))
            .map(|constructor| arguments_accepted(constructor.fun))
            .collect()
    }

    /// `names` with the typedefs naming any of them, through other typedefs
    /// too.
    fn related_names(&self, mut names: HashSet<String>) -> HashSet<String> {
        loop {
            let found: Vec<String> = self
                .typedefs
                .iter()
                .filter(|(name, target)| {
                    !names.contains(name) && tokens_mention(target.clone(), &names)
                })
                .map(|(name, _)| name.clone())
                .collect();
            if found.is_empty() {
                return names;
            }
            names.extend(found);
        }
    }
}

/// Each typedef in `apis`, by Rust name, with what it names.
fn typedef_targets(apis: &ApiVec<FnPrePhase1>) -> Vec<(String, proc_macro2::TokenStream)> {
    apis.iter()
        .filter_map(|api| match api {
            Api::Typedef { name, analysis, .. } => Some((
                name.name.get_final_item().to_string(),
                match &analysis.kind {
                    TypedefKind::Type(item) => item.ty.to_token_stream(),
                    TypedefKind::Use(ty) => ty.to_token_stream(),
                },
            )),
            _ => None,
        })
        .collect()
}

/// Whether C++ may pick `fun` to construct a class inheriting it: not a copy
/// or move constructor, which the class's own hide.
const fn is_candidate(fun: &FuncToConvert) -> bool {
    !matches!(
        fun.facts.special_member,
        Some(SpecialMemberKind::CopyConstructor | SpecialMemberKind::MoveConstructor)
    )
}

/// Whether `fun` is a constructor a class may inherit and autocxx binds:
/// one taking arguments, which a default constructor may if each has a
/// default, other than a copy or move constructor.
fn inheritable_kind(fun: &FuncToConvert) -> bool {
    matches!(
        fun.facts.special_member,
        None | Some(SpecialMemberKind::DefaultConstructor)
    ) && fun.declared_parameters() > 0
}

/// The constructors a class inherits from one base, or why it inherits none.
type InheritableFrom<'r, 'a> = Result<Vec<&'r ReportedConstructor<'a>>, String>;

/// How many arguments `fun` accepts.
fn arguments_accepted(fun: &FuncToConvert) -> RangeInclusive<usize> {
    let declared = fun.declared_parameters();
    let least = declared.saturating_sub(fun.facts.defaulted_parameters);
    if fun.variadic {
        least..=usize::MAX
    } else {
        least..=declared
    }
}

/// Whether a parameter type of `fun` names any of `names`.
fn mentions_any(fun: &FuncToConvert, names: &HashSet<String>) -> bool {
    fun.inputs.iter().any(|arg| match &arg.0 {
        syn::FnArg::Typed(typed) if !is_this(&arg.0) => {
            tokens_mention(typed.ty.to_token_stream(), names)
        }
        _ => false,
    })
}

/// Whether `tokens` hold an identifier among `names`.
fn tokens_mention(tokens: proc_macro2::TokenStream, names: &HashSet<String>) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Ident(ident) => names.contains(&ident.to_string()),
        proc_macro2::TokenTree::Group(group) => tokens_mention(group.stream(), names),
        _ => false,
    })
}

/// Every constructor in `apis`, by the class it constructs.
fn reported_constructors(
    apis: &ApiVec<FnPrePhase1>,
) -> HashMap<QualifiedName, Vec<ReportedConstructor<'_>>> {
    let mut constructors: HashMap<QualifiedName, Vec<ReportedConstructor<'_>>> = HashMap::new();
    for api in apis.iter() {
        if let Api::Function {
            fun,
            analysis:
                FnAnalysis {
                    kind:
                        FnKind::Method {
                            impl_for,
                            method_kind: MethodKind::Constructor { .. },
                        },
                    ignore_reason,
                    ..
                },
            ..
        } = api
        {
            constructors
                .entry(impl_for.clone())
                .or_default()
                .push(ReportedConstructor {
                    fun,
                    // A base off the allowlist has its constructors
                    // refused for that alone; the inherited ones are
                    // analyzed again on the class.
                    inheritable: matches!(
                        ignore_reason,
                        Ok(())
                            | Err(ConvertErrorWithContext(
                                ConvertErrorFromCpp::MethodOfNonAllowlistedType,
                                _
                            ))
                    ) && matches!(fun.facts.cpp_vis, CppVisibility::Public)
                        && inheritable_kind(fun),
                });
        }
    }
    constructors
}

/// [`FollowSteps`] for inherited constructors: C++ inherits them from the
/// class the using-declaration names, which has to be a base the class itself
/// names, and follows no using-declaration of that class's.
struct ConstructorSteps<'a>(&'a HashMap<QualifiedName, Ancestry>);

impl FollowSteps for ConstructorSteps<'_> {
    fn declares(&self, _: &QualifiedName, _: &str) -> bool {
        true
    }

    fn names(&self, class: &QualifiedName, using: &UsingDeclaration) -> Option<QualifiedName> {
        using.source_scope.clone().filter(|base| {
            self.0
                .get(class)
                .is_some_and(|ancestry| ancestry.bases.contains(base))
        })
    }
}

/// The note a public `using Base::Base;` leaves when it brings in nothing,
/// named after the base as C++ names what it inherits.
fn inheriting_constructors_note(
    class: &QualifiedName,
    using: &UsingDeclaration,
    spellings: &HashMap<&QualifiedName, String>,
    why: String,
) -> MemberNote {
    // A class template instantiation's constructors are named after the
    // template, and the header's spelling of it is the one there is.
    let (named, base) = match (&using.specialization, &using.written_scope) {
        (Some(_), Some(written)) => (
            instantiation_bases::written_class_name(written),
            written.clone(),
        ),
        _ => {
            let base = using
                .source_scope
                .as_ref()
                .map_or(using.name.as_str(), QualifiedName::get_final_item);
            (
                base,
                using
                    .source_scope
                    .as_ref()
                    .and_then(|base| spellings.get(base).cloned())
                    .unwrap_or_else(|| base.to_string()),
            )
        }
    };
    MemberNote::on_member(
        class.clone(),
        named.to_string(),
        Some(CppOriginalName::from_data_member_name(named)),
        ConvertErrorFromCpp::InheritingConstructors { base, why },
    )
}

/// The data member an accessor autocxx synthesized reads or writes, by its C++
/// name; `None` for any other function.
fn accessed_member(fun: &FuncToConvert) -> Option<&str> {
    match &fun.synthetic_cpp {
        Some((CppFunctionBody::FieldRead(member) | CppFunctionBody::FieldWrite(member), _)) => {
            Some(member)
        }
        _ => None,
    }
}

/// Whether a using-declaration naming `declared` names this member. bindgen
/// names a call operator `operator_call` and every conversion function
/// `operator_conversion`, and a using-declaration spells either by its C++
/// name.
fn using_declaration_names(declared: &str, name: &ApiName, fun: &FuncToConvert) -> bool {
    match (fun.facts.conversion_target(), fun.facts.operator()) {
        (Some(target), _) => {
            let declared = conversion_names::compact(declared);
            conversion_names::conversion_function_names(target)
                .iter()
                .any(|own| conversion_names::compact(own) == declared)
        }
        (None, _) if fun.facts.is_call_operator() => declared == CALL_OPERATOR,
        (None, Some(operator)) => declared == operator.cpp_name(),
        (None, None) => declared == name.cpp_name().to_string_for_cpp_generation(),
    }
}

/// The Rust name a call operator asks for.
const CALL_OPERATOR_RUST_NAME: &str = "call";

/// The name the note on a class which declares `operator<=>` is made under.
const THREE_WAY_COMPARISON_RUST_NAME: &str = "operator_cmp";

/// Each parameter taken by reference, or by mutable reference where
/// `mutable_only`, as a borrow source naming it: the receiver, and the others
/// by position. The slot a value is returned into is none.
fn operand_borrow_sources(
    param_details: &[ArgumentAnalysis],
    params: &Punctuated<FnArg, Comma>,
    mutable_only: bool,
) -> Vec<BorrowSource> {
    let mut position = 0;
    let mut sources = Vec::new();
    for (pd, _) in param_details.iter().zip(params.iter()) {
        let borrowed = pd.has_lifetime && (pd.is_mutable_reference || !mutable_only);
        if pd.self_type.is_some() {
            if borrowed {
                sources.push(BorrowSource::Receiver);
            }
        } else if !pd.is_placement_return_destination {
            if borrowed {
                sources.push(BorrowSource::Position(position));
            }
            position += 1;
        }
    }
    sources
}

/// The name an operator bindgen named for its operator asks for, before it
/// is numbered: a comparison's for the comparison, and another overloaded
/// operator's for the operator and for which operand the method's receiver
/// stands for. `None` for any other function.
fn operator_rust_stem(fun: &FuncToConvert) -> Option<&'static str> {
    Some(match fun.facts.operator()? {
        CppOperator::Comparison(operator) => comparison_operator_rust_name(operator),
        CppOperator::Overloaded(operator) => {
            let receiver = match &fun.synthetic_cpp {
                Some((CppFunctionBody::OperatorCall { receiver, .. }, _)) => *receiver,
                _ => OperatorReceiver::First,
            };
            match receiver {
                OperatorReceiver::First => None,
                OperatorReceiver::Second => reflected_operator_rust_name(operator),
                OperatorReceiver::Streamed => stream_operator_rust_name(operator),
            }
            .unwrap_or_else(|| overloaded_operator_rust_name(operator))
        }
    })
}

/// The Rust name a comparison operator asks for: the name bindgen generates
/// it under.
const fn comparison_operator_rust_name(operator: ComparisonOperator) -> &'static str {
    match operator {
        ComparisonOperator::Equal => "operator_eq",
        ComparisonOperator::NotEqual => "operator_ne",
        ComparisonOperator::Less => "operator_lt",
        ComparisonOperator::Greater => "operator_gt",
        ComparisonOperator::LessEqual => "operator_le",
        ComparisonOperator::GreaterEqual => "operator_ge",
        ComparisonOperator::ThreeWay => THREE_WAY_COMPARISON_RUST_NAME,
    }
}

/// The operators bindgen reported for one class, beside the methods it
/// generated: what a note about an operator which is not bound stands on.
struct ReportedOperators {
    conversions: Vec<ConversionFunction>,
    calls: Vec<CallOperator>,
    /// The comparison operators bindgen generated nothing for, with their
    /// access.
    ungenerated_comparisons: Vec<(ComparisonOperator, CppVisibility)>,
    /// The other overloaded operators bindgen generated nothing for.
    ungenerated_overloaded: Vec<UngeneratedOverloadedOperator>,
}

/// The doc comment on a conversion operator's binding, which says which C++
/// conversion function it binds: the binding's name is autocxx's own.
fn conversion_doc(
    target: &str,
    receiver_mutability: Option<ReceiverMutability>,
    fun: &FuncToConvert,
) -> Vec<Attribute> {
    let constness = match receiver_mutability {
        Some(ReceiverMutability::Const) => " const",
        _ => "",
    };
    let volatility = if fun.facts.object.is_volatile {
        " volatile"
    } else {
        ""
    };
    let ref_qualifier = match fun.facts.object.ref_qualifier {
        CppRefQualifier::None => "",
        CppRefQualifier::LValue => " &",
        CppRefQualifier::RValue => " &&",
    };
    make_doc_attrs(&format!(
        " C++: conversion operator `operator {target}(){constness}{volatility}{ref_qualifier}`."
    ))
}

/// A note saying which C++ declaration a function came from, for a function
/// autocxx could not give the name C++ spells it with.
///
/// Without one, `get1` or `new2` in the generated code means counting
/// declarations in the header to find out which overload it is, and `type_`
/// means guessing that C++ wrote `type`. The book says as much about the
/// numbering: "essentially awful without rust-analyzer IDE support" - which is
/// exactly where a doc comment shows up.
///
/// Where C++ declares several functions of the name in one scope, each of them
/// is given `overload`, the C++ signature it binds, which is what tells the
/// declarations apart. The one which kept its name gets it too. See
/// [`cpp_signature`] for where its spelling comes from. Where a parameter has
/// no spelling the note falls back to the C++ name; the declaration which kept
/// it then gets no note.
///
/// A numbered note also says the position among the declarations of that
/// name, which is the fact the Rust name loses: a suffix skips numbers taken by
/// real functions, so `get3` need not be the fourth `get`.
///
/// The position is counted in the order autocxx met the declarations, and the
/// note claims exactly that rather than the header's order, which analysis does
/// not always follow - a member function template is met after every ordinary
/// method. An ordinal of 0 means no earlier declaration shares the C++ name at
/// all: the requested Rust name was taken by something else, as `type`'s
/// keyword rename `type_` is by a genuine `type_`, and calling that an
/// overload would number a set of one - so the name is said with
/// `index_note`, the name index's reason, where it has one.
fn rename_doc(
    rust_name: &str,
    cpp_original_name: Option<&CppOriginalName>,
    provenance: &Provenance,
    kind: &FnKind,
    overload_index: Option<usize>,
    overload: Option<&str>,
    index_note: Option<String>,
) -> Vec<Attribute> {
    if !matches!(provenance, Provenance::Bindgen) {
        // autocxx synthesized this; there is no C++ declaration to point at,
        // only the index's reason where the name it asked for was taken.
        return index_note
            .map(|note| parse_quote! { #[doc = #note] })
            .into_iter()
            .collect();
    }
    let Some(cpp_name) = cpp_original_name.map(CppOriginalName::for_validation) else {
        return Vec::new();
    };
    // A type has one destructor, so `drop` has nothing to disambiguate.
    if matches!(
        kind,
        FnKind::TraitMethod {
            kind: TraitMethodKind::Destructor,
            ..
        }
    ) {
        return Vec::new();
    }
    let is_constructor = matches!(
        kind,
        FnKind::Method {
            method_kind: MethodKind::Constructor { .. },
            ..
        } | FnKind::TraitMethod {
            kind: TraitMethodKind::CopyConstructor | TraitMethodKind::MoveConstructor,
            ..
        }
    );
    let what = if is_constructor {
        "constructor"
    } else {
        "overload"
    };
    if let Some(signature) = overload {
        let position = match (overload_index, is_constructor) {
            (Some(index), true) => format!(
                ", constructor {} of `{cpp_name}`, counting in the order autocxx met them",
                index + 1
            ),
            (Some(index), false) => format!(
                ", declaration {} of that name, counting in the order autocxx met them",
                index + 1
            ),
            (None, _) => String::new(),
        };
        return make_doc_attrs(&format!(" C++: {what} `{signature}`{position}."));
    }
    let note = match (overload_index, is_constructor) {
        // A constructor's C++ name is the type's, so naming it says nothing the
        // `impl` block does not; which of the constructors this is, does.
        (Some(index @ 1..), true) => format!(
            " C++: constructor {} of `{cpp_name}`, counting in the order autocxx met them.",
            index + 1
        ),
        (Some(index @ 1..), false) => format!(
            " C++: `{cpp_name}`, declaration {} of that name, counting in the order autocxx met \
             them.",
            index + 1
        ),
        // Renamed although no earlier declaration shares the C++ name: the
        // requested Rust name was taken by something else. Nothing to number.
        (Some(0), true) => format!(" C++: a constructor of `{cpp_name}`."),
        (Some(0), false) => index_note.unwrap_or_else(|| format!(" C++: `{cpp_name}`.")),
        // A lone constructor is the only one a reader could mean.
        (None, true) => return Vec::new(),
        (None, false) if rust_name != cpp_name => format!(" C++: `{cpp_name}`."),
        (None, false) => return Vec::new(),
    };
    make_doc_attrs(&note)
}

/// `cpp_name(parameters)` with the receiver's qualifiers, as C++ declares the
/// function, or `None` where a parameter has no spelling.
///
/// Each parameter is spelled from the type it was converted to, the way the
/// C++ autocxx generates names that type, with the reference or pointer C++
/// declared it through; that is the signature the bridge holds the function
/// to. A qualifier C++ puts on a parameter itself is not part of the
/// function's type and is not written.
/// `fun`'s C++ signature as a note lists it, or its name with `(...)` where
/// a parameter did not convert.
fn described_member(cpp_name: &str, fun: &FuncToConvert, analysis: &FnAnalysis) -> String {
    let receiver = analysis
        .param_details
        .iter()
        .find_map(|param| param.self_type.as_ref().map(|(_, mutability)| *mutability));
    let converted = analysis
        .param_details
        .iter()
        .filter(|param| param.is_declared())
        .count()
        + usize::from(receiver.is_some())
        == fun.inputs.len();
    converted
        .then(|| {
            cpp_signature(
                cpp_name,
                &analysis.param_details,
                receiver,
                fun.facts.object.ref_qualifier,
            )
        })
        .flatten()
        .unwrap_or_else(|| format!("{cpp_name}(...)"))
}

fn cpp_signature(
    cpp_name: &str,
    params: &[ArgumentAnalysis],
    receiver: Option<ReceiverMutability>,
    ref_qualifier: CppRefQualifier,
) -> Option<String> {
    let params = params
        .iter()
        .filter(|param| param.is_declared())
        .map(|param| param.cpp_spelling.as_deref())
        .collect::<Option<Vec<_>>>()?
        .join(", ");
    let constness = match receiver {
        Some(ReceiverMutability::Const) => " const",
        _ => "",
    };
    let reference = match ref_qualifier {
        CppRefQualifier::None => "",
        CppRefQualifier::LValue => " &",
        CppRefQualifier::RValue => " &&",
    };
    Some(format!("{cpp_name}({params}){constness}{reference}"))
}

/// The doc comment on a member of a base's overload set imported onto a
/// deriving class: which declaration it binds, and where that is.
fn inherited_overload_doc(
    cpp_original_name: Option<&CppOriginalName>,
    params: &[ArgumentAnalysis],
    receiver: Option<ReceiverMutability>,
    ref_qualifier: CppRefQualifier,
    base: &str,
) -> Vec<Attribute> {
    let Some(cpp_name) = cpp_original_name.map(CppOriginalName::for_validation) else {
        return Vec::new();
    };
    let declaration = cpp_signature(cpp_name, params, receiver, ref_qualifier)
        .unwrap_or_else(|| cpp_name.to_string());
    make_doc_attrs(&format!(
        " C++: overload `{declaration}`, inherited from `{base}`."
    ))
}

/// Each class a comparison operator takes by value which its binding takes by
/// reference for C++ to copy: a first operand copied from the receiver, then
/// each parameter's. See [`FnAnalyzer::copied_comparison_operand`].
pub(crate) fn copied_comparison_operands<'a>(
    fun: &'a FuncToConvert,
    analysis: &'a FnAnalysis,
) -> impl Iterator<Item = &'a QualifiedName> {
    let receiver = match (&fun.synthetic_cpp, &analysis.kind) {
        (
            Some((
                CppFunctionBody::NonMemberComparison {
                    receiver_by_value: true,
                    ..
                },
                _,
            )),
            FnKind::Method { impl_for, .. },
        ) => Some(impl_for),
        _ => None,
    };
    receiver.into_iter().chain(
        analysis
            .param_details
            .iter()
            .filter_map(|param| param.copied_class.as_ref()),
    )
}

/// The type of member function `fun` as C++ declares it, for a pointer to
/// member of exactly that type: each part spelled from what conversion kept of
/// the declaration, every name qualified from the global namespace.
///
/// Refused wherever conversion did not keep all of it: a top-level `const` or
/// `volatile` on the return type, a `volatile` the converted type drops, a
/// parameter which was not converted. Also for what such a pointer cannot
/// reach or carry: a `volatile` or `&&`-qualified member, a variadic one, one
/// with an explicit object parameter.
fn member_signature(
    fun: &FuncToConvert,
    param_details: &[ArgumentAnalysis],
    receiver_mutability: Option<ReceiverMutability>,
    ret: &ReturnTypeAnalysis,
    spell: impl Fn(&DeclaredCppType) -> Option<String>,
) -> Result<MemberSignature, InexactSignature> {
    if fun.facts.object.explicit_object {
        return Err(InexactSignature::ExplicitObject);
    }
    let receiver = receiver_mutability.ok_or(InexactSignature::NoReceiver)?;
    exact_signature(fun, param_details, Some(receiver), ret, spell)
}

/// The type of `fun` as [`member_signature`] describes it, `receiver` being
/// `None` for a free function or a static member.
fn exact_signature(
    fun: &FuncToConvert,
    param_details: &[ArgumentAnalysis],
    receiver: Option<ReceiverMutability>,
    ret: &ReturnTypeAnalysis,
    spell: impl Fn(&DeclaredCppType) -> Option<String>,
) -> Result<MemberSignature, InexactSignature> {
    if fun.facts.object.explicit_object {
        return Err(InexactSignature::ExplicitObject);
    }
    if fun.facts.object.is_volatile {
        return Err(InexactSignature::VolatileMember);
    }
    if matches!(fun.facts.object.ref_qualifier, CppRefQualifier::RValue) {
        return Err(InexactSignature::RValueQualified);
    }
    if fun.variadic {
        return Err(InexactSignature::Variadic);
    }
    // A reference's qualifiers are its referent's, spelled in its type. cxx's
    // `rust::Str` and `rust::Slice<T>` are values Rust spells as references.
    let ret_qualifiers =
        if (ret.was_reference && !returns_cxx_view(&ret.rt)) || ret.was_rvalue_reference {
            ReturnQualifiers::default()
        } else {
            ReturnQualifiers {
                is_const: ret.was_const,
                is_volatile: ret.was_volatile,
            }
        };
    // A qualified class result has to be copied out by a constructor, which
    // it may not have.
    if !ret_qualifiers.suffix().is_empty() && !ret.is_scalar_value {
        return Err(InexactSignature::QualifiedReturn);
    }
    let params: Vec<&ArgumentAnalysis> = param_details
        .iter()
        .filter(|param| param.is_declared())
        .collect();
    // `this` is the one input which is not a parameter.
    if params.len() + usize::from(receiver.is_some()) != fun.inputs.len() {
        return Err(InexactSignature::UnconvertedParameter);
    }
    let exact = |ty: Option<&DeclaredCppType>, what: String| {
        ty.and_then(|ty| {
            let spelled = match ty {
                DeclaredCppType::Spelled(spelled) => spelled.as_str().to_string(),
                _ => conversion_names::globally_qualified(&spell(ty)?)?,
            };
            Some((ty.clone(), spelled))
        })
        .ok_or(InexactSignature::Unspellable(what))
    };
    // No conversion is `void`.
    let (ret, spelled_ret) = if ret.conversion.is_none() {
        (None, "void".to_string())
    } else {
        let (ty, spelled) = exact(ret.declared_cpp.as_ref(), "return type".to_string())?;
        (Some(ty), spelled)
    };
    // A qualifier after a function pointer's spelling would qualify its
    // return type.
    if !ret_qualifiers.suffix().is_empty() && matches!(ret, Some(DeclaredCppType::Spelled(_))) {
        return Err(InexactSignature::QualifiedReturn);
    }
    let (params, spelled_params): (Vec<_>, Vec<_>) = params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            exact(
                param.declared_cpp.as_ref(),
                format!("parameter {}", index + 1),
            )
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .unzip();
    let is_const = matches!(receiver, Some(ReceiverMutability::Const));
    let lvalue_ref_qualified = matches!(fun.facts.object.ref_qualifier, CppRefQualifier::LValue);
    Ok(MemberSignature {
        ret,
        ret_qualifiers,
        params,
        is_const,
        lvalue_ref_qualified,
        spelled: format!(
            "{spelled_ret}{} ({}){}{}",
            ret_qualifiers.suffix(),
            spelled_params.join(", "),
            if is_const { " const" } else { "" },
            if lvalue_ref_qualified { " &" } else { "" },
        ),
    })
}

/// Whether `rt` is a `rust::Str` or `rust::Slice<T>`, which Rust spells as a
/// reference.
fn returns_cxx_view(rt: &ReturnType) -> bool {
    matches!(rt, ReturnType::Type(_, ty) if matches!(
        &**ty,
        Type::Reference(r) if matches!(&*r.elem, Type::Slice(_))
            || matches!(&*r.elem, Type::Path(p) if p.path.is_ident("str"))
    ))
}

/// The Rust name a note left in place of a C++ member would take, or `None`
/// where there is none to take.
///
/// [`ideal_rust_name`] cannot be asked directly, because it decides by building
/// the identifier and `Ident::new` panics rather than refusing on a name C++
/// spells with something which is not an identifier - `operator()`. So the
/// spelling is checked before it and its answer after: `_` lexes as an
/// identifier and is not one Rust lets anything be called, and an item under
/// that name would be dropped later without a word.
fn note_rust_name(cpp_name: &CppOriginalName) -> Option<String> {
    let spelling = cpp_name.for_validation();
    if syn::parse_str::<syn::Ident>(spelling).is_err()
        && syn::parse_str::<syn::Ident>(&format!("{spelling}_")).is_err()
    {
        return None;
    }
    let name = ideal_rust_name(spelling.to_string(), Some(cpp_name));
    syn::parse_str::<syn::Ident>(&name).is_ok().then_some(name)
}

/// Whether this function is a constructor, and if so the suffix which
/// distinguishes it from the type's other constructors.
///
/// bindgen classifies every method it saw, so `method_kind` answers the first
/// question outright. The suffix is then whatever the name has beyond the
/// type's own, which is nothing for every constructor bindgen reports - their
/// names are the type's - leaving them to be numbered by the overload tracker
/// which numbers everything else.
///
/// A name is consulted only where there is no kind, which means a function
/// autocxx synthesized and bindgen never saw. (A free function arrives without
/// one too, but this is reached only once a receiver type has been found.)
/// That fallback is a guess - a method C++ calls `Widget3` on class `Widget`
/// reads exactly like `Widget`'s fourth constructor - and google/autocxx#995
/// is that guess being wrong. A synthesized function reaches it only where its
/// name is one autocxx chose: a synthesized constructor is named for its type
/// on purpose (see [`CppOriginalName::from_type_name_for_constructor`]), and
/// every other such function is a wrapper autocxx also named. A field accessor
/// takes its name from C++, where a data member may share its class's name, so
/// `analysis::field_accessors` states the kind rather than leaving it to be
/// guessed at.
fn constructor_with_suffix<'a>(
    rust_name: &'a str,
    nested_type_ident: &str,
    method_kind: Option<CppMethodKind>,
) -> Option<&'a str> {
    match method_kind {
        Some(CppMethodKind::Constructor) => Some(
            rust_name
                .strip_prefix(nested_type_ident)
                .unwrap_or_default(),
        ),
        Some(_) => None,
        None => rust_name
            .strip_prefix(nested_type_ident)
            .filter(|suffix| suffix.is_empty() || suffix.parse::<u32>().is_ok()),
    }
}

impl Api<FnPhase> {
    pub(crate) fn name_for_allowlist(&self) -> QualifiedName {
        match &self {
            Self::Function { fun, analysis, .. } => match analysis.kind {
                FnKind::Method { ref impl_for, .. } | FnKind::TraitMethod { ref impl_for, .. } => {
                    impl_for.clone()
                }
                FnKind::Function => {
                    QualifiedName::new(self.name().get_namespace(), fun.ident.clone())
                }
            },
            Self::RustSubclassFn { subclass, .. } => subclass.0.name.clone(),
            // A static data member's associated constant is part of its
            // class, as a method is.
            Self::Const {
                member: Some(member),
                ..
            } => member.class.clone(),
            Self::IgnoredItem {
                name,
                note: Note::Stub(ctx),
                ..
            } => match ctx.get_type() {
                ErrorContextType::Method { self_ty, .. } => {
                    QualifiedName::new(name.name.get_namespace(), self_ty.clone())
                }
                // `lookup`, not the sanitized name we generate code under:
                // the user's directive names the item as they know it, and
                // has never heard of our scrubbed spelling.
                ErrorContextType::Item(id) | ErrorContextType::SanitizedItem { lookup: id, .. } => {
                    QualifiedName::new(name.name.get_namespace(), id.clone())
                }
            },
            _ => self.name().clone(),
        }
    }

    /// Every name by which one of the user's allowlist directives
    /// (`generate!` and friends) might refer to this API.
    ///
    /// Most APIs answer to a single name, but a free function answers to
    /// two more:
    /// * the name it actually gets in the generated `ffi` mod. For an
    ///   overload that name is invented here, by the overload tracker, and
    ///   need not resemble anything bindgen produced: the third `daft`
    ///   overload becomes `daft3` if real `daft1` and `daft2` functions
    ///   are in the way. This is the name the user writes.
    /// * its C++ name, which all its overloads share, so that
    ///   `generate!("daft")` pulls in the whole family without the user
    ///   having to name each overload.
    pub(crate) fn allowlist_names(
        &self,
        nested_cpp_names: &NestedCppNames,
    ) -> impl Iterator<Item = String> {
        // Both of these may be nested types, and so answer to the name C++
        // knows them by as well as to the `Outer_Inner` bindgen flattened them
        // into. `name_for_allowlist` in particular is the type a method hangs
        // off, which is how `generate!("ns::Outer::Inner")` reaches the
        // methods of a nested class. See google/autocxx#1422.
        let mut names: Vec<String> = nested_cpp_names
            .spellings(self.name())
            .chain(nested_cpp_names.spellings(&self.name_for_allowlist()))
            .collect();
        let ns = self.name().get_namespace();
        // Not via QualifiedName: a C++ name need not be a legal Rust
        // identifier (`operator==`). Such a name never matches a directive.
        let qualify = |name: &str| ns.name_of(name).written();
        match self {
            Self::Function {
                fun,
                analysis:
                    FnAnalysis {
                        kind: FnKind::Function,
                        rust_name,
                        ..
                    },
                ..
            } => {
                names.push(qualify(rust_name));
                if let Some(original_name) = fun.original_name.as_ref() {
                    names.push(qualify(original_name.for_original_name_map()));
                }
            }
            // `name_for_allowlist` above went through `to_cpp_name`, which
            // rewrites anything sharing a name with a built-in type back to
            // its C++ spelling - the overload named `i8` would only answer
            // to `int8_t`. The user wrote the Rust name, so offer that too.
            Self::IgnoredItem {
                name,
                note: Note::Stub(ctx),
                ..
            } => match ctx.get_type() {
                ErrorContextType::Item(id) | ErrorContextType::SanitizedItem { lookup: id, .. } => {
                    names.push(qualify(&id.to_string()));
                    if let Some(cpp_name) = name.cpp_name_if_present() {
                        names.push(qualify(cpp_name.for_original_name_map()));
                    }
                }
                // A method answers to its type, and a type whose name
                // collided would have been sanitized into the arm above,
                // so `to_cpp_name` left this one alone.
                ErrorContextType::Method { .. } => {}
            },
            Self::Static { name, .. } | Self::Const { name, .. } => {
                names.extend(name.renamed_cpp_spelling());
            }
            _ => {}
        }
        names.extend(self.name_info().keyword_cpp_spelling());
        names.into_iter()
    }

    /// Whether this API requires generation of additional C++.
    /// This seems an odd place for this function (as opposed to in the [`codegen_cpp`]
    /// module) but, as it happens, even our Rust codegen phase needs to know if
    /// more C++ is needed (so it can add #includes in the cxx mod).
    /// And we can't answer the question _prior_ to this function analysis phase.
    pub(crate) const fn needs_cpp_codegen(&self) -> bool {
        matches!(
            &self,
            Self::Function {
                analysis: FnAnalysis {
                    cpp_wrapper: Some(..),
                    ignore_reason: Ok(()),
                    externally_callable: true,
                    ..
                },
                ..
            } | Self::StringConstructor { .. }
                | Self::ConcreteType { .. }
                | Self::ExternCppType {
                    instantiation_typedef: Some(_),
                    ..
                }
                | Self::CType { .. }
                | Self::RustSubclassFn { .. }
                | Self::Subclass { .. }
                | Self::Struct {
                    analysis: PodAndDepAnalysis {
                        pod: PodAnalysis {
                            kind: TypeKind::Pod,
                            ..
                        },
                        ..
                    },
                    ..
                }
        )
    }
}

/// What a `std::string_view` parameter turned out to be.
enum StringViewParameter<'a> {
    /// A view the C++ wrapper can build: one taken by value, or by `const&`,
    /// which binds to the wrapper's temporary. Carries the `string_view` type
    /// itself, which is what the wrapper's call has to be spelt in terms of.
    Buildable(&'a Type),
    /// A mutable `std::string_view&`, which is an out-parameter.
    Mutable,
    /// A `std::string_view*`, or a `std::string_view&&`, which reaches here as
    /// the same pointer. Either way it is a handle to a view which must
    /// already exist, and Rust has none to point at.
    Indirect,
}

/// Whether `ty` - a type the converter has finished with, so aliases are
/// already resolved - names `std::string_view` anywhere a generated signature
/// would have to spell it.
fn mentions_string_view(ty: &Type) -> bool {
    match ty {
        Type::Path(p) => {
            known_types().is_string_view(&QualifiedName::from_type_path(p))
                || matches!(p.path.segments.last().map(|seg| &seg.arguments),
                    Some(syn::PathArguments::AngleBracketed(args))
                        if args.args.iter().any(|arg| matches!(arg,
                            syn::GenericArgument::Type(inner) if mentions_string_view(inner))))
        }
        Type::Ptr(p) => mentions_string_view(&p.elem),
        Type::Reference(r) => mentions_string_view(&r.elem),
        _ => false,
    }
}

/// Whether `ty` - a parameter as the type converter left it - is a
/// `std::string_view`, and in which of the shapes autocxx does something
/// about. `None` for everything else.
fn string_view_parameter(ty: &Type) -> Option<StringViewParameter<'_>> {
    let is_string_view = |ty: &Type| {
        matches!(ty, Type::Path(p)
            if known_types().is_string_view(&QualifiedName::from_type_path(p)))
    };
    match ty {
        Type::Path(p) => {
            // `Pin<&mut std::string_view>` is what a mutable reference has
            // become by now; anything else which is a path is the view itself.
            extract_pinned_mutable_reference_type(p).map_or_else(
                || is_string_view(ty).then_some(StringViewParameter::Buildable(ty)),
                |inner| is_string_view(inner).then_some(StringViewParameter::Mutable),
            )
        }
        Type::Reference(r) if is_string_view(&r.elem) => Some(match r.mutability {
            Some(_) => StringViewParameter::Mutable,
            None => StringViewParameter::Buildable(&r.elem),
        }),
        // A `std::string_view*`, and a `std::string_view&&`, which the type
        // converter has made the same pointer of by now.
        Type::Ptr(p) if is_string_view(&p.elem) => Some(StringViewParameter::Indirect),
        _ => None,
    }
}

fn return_type_is_reference(output: &crate::minisyn::ReturnType) -> bool {
    if let ReturnType::Type(_, ty) = &output.0 {
        type_is_reference(ty.as_ref(), true)
    } else {
        false
    }
}

/// Why a reference-returning function is declined when no
/// `returns_borrow_from!` directive settles which input the reference borrows
/// from - or `None` where nothing needs settling.
///
/// cxx only allows functions to return a reference if they take exactly one
/// reference as a parameter, which is also the only shape whose output
/// lifetime needs no one's word. Where several counts are wrong at once, the
/// last one computed wins, exactly as consecutive `set_ignore_reason` calls
/// always resolved it.
///
/// The mutable case is a bit more subtle. We can't have:
///    `fn foo(thing: &Thing) -> &mut OtherThing`
/// because Rust doesn't allow it.
/// We could probably allow:
///    `fn foo(thing: &mut Thing, thing2: &mut OtherThing) -> &mut OtherThing`
/// but probably cxx doesn't allow that. (I haven't checked). Even if it did,
/// there's ambiguity here so won't allow it.
fn undirected_reference_refusal(
    param_details: &[ArgumentAnalysis],
    cpp_name: &str,
    returns_mutable_reference: bool,
) -> Option<ConvertErrorFromCpp> {
    let mut refusal = None;
    // The `impl AsCppStringView` of a `const std::string_view&` lends C++ a
    // view built for the call, so a returned reference cannot borrow from it.
    // Every other converted reference, a `CppRef` above all, still lends.
    let lends_borrow =
        |pd: &&ArgumentAnalysis| pd.has_lifetime && !pd.conversion.borrowed_for_the_call();
    let num_input_references = param_details.iter().filter(lends_borrow).count();
    if num_input_references == 0 {
        refusal = Some(ConvertErrorFromCpp::NoInputReference(cpp_name.to_string()));
    }
    if num_input_references > 1 {
        refusal = Some(ConvertErrorFromCpp::MultipleInputReferences(
            cpp_name.to_string(),
        ));
    }
    if returns_mutable_reference {
        let num_input_mutable_references = param_details
            .iter()
            .filter(|pd| lends_borrow(pd) && pd.is_mutable_reference)
            .count();
        if num_input_mutable_references == 0 {
            refusal = Some(ConvertErrorFromCpp::NoMutableInputReference(
                cpp_name.to_string(),
            ));
        }
        if num_input_mutable_references > 1 {
            refusal = Some(ConvertErrorFromCpp::MultipleMutableInputReferences(
                cpp_name.to_string(),
            ));
        }
    }
    refusal
}

/// Beside a parameter the bridge takes as a reference the Rust wrapper makes
/// for the call, and so lends nothing, marks the one reference parameter
/// which does lend as the borrow source: the bridge declaration takes both as
/// references, and Rust cannot elide a returned lifetime between two.
fn name_sole_lender(param_details: &mut [ArgumentAnalysis]) {
    if param_details
        .iter()
        .any(|pd| pd.conversion.borrowed_for_the_call())
    {
        if let Some(lender) = param_details
            .iter_mut()
            .find(|pd| pd.has_lifetime && !pd.conversion.borrowed_for_the_call())
        {
            lender.is_borrow_source = true;
        }
    }
}

/// Which parameter a `returns_borrow_from!` directive names, in this
/// declaration, or why nothing here can keep the promise it makes.
///
/// The directive is a statement about C++ which autocxx cannot check: whether
/// the reference really does point into that parameter is the author's word.
/// What can be checked is whether the promise is expressible at all, and each
/// refusal below is a shape where honouring it would produce a Rust signature
/// which lies:
///
/// * a parameter passed by value, as a pointer or as an rvalue reference has
///   no lifetime in the generated signature to give away;
/// * a parameter the Rust wrapper converts hands C++ a temporary built from
///   the caller's argument rather than the caller's own borrow, and the
///   temporary dies inside the wrapper;
/// * a mutable reference borrowed out of a const one is a `&mut` derived from
///   a `&`, which Rust does not have and C++ reaches only through a
///   `const_cast`.
///
/// A name which resolves to nothing here is not an error about the directive -
/// it claims a whole overload set, and an overload without such a parameter is
/// one it does not cover. The caller treats that overload as if no directive
/// had been written, and keeps the error this returns only for the stub of one
/// still declined; see the `resolve_borrow_source` call site.
/// The parameters `[[clang::lifetimebound]]` marks on `fun` as what a returned
/// reference borrows from, by index into `params`; none unless every one it
/// marks resolves to a reference parameter.
fn lifetimebound_sources(
    fun: &FuncToConvert,
    param_details: &[ArgumentAnalysis],
    params: &Punctuated<FnArg, Comma>,
    function: &str,
    returns_mutable_reference: bool,
) -> Vec<usize> {
    fun.facts
        .attributes
        .borrow_sources()
        .iter()
        .map(|source| {
            resolve_borrow_source(
                source,
                &fun.facts.cpp_param_names,
                param_details,
                params,
                function,
                returns_mutable_reference,
            )
            .ok()
        })
        .collect::<Option<Vec<usize>>>()
        .unwrap_or_default()
}

fn resolve_borrow_source(
    source: &BorrowSource,
    cpp_names: &[Option<String>],
    param_details: &[ArgumentAnalysis],
    params: &Punctuated<FnArg, Comma>,
    function: &str,
    returns_mutable_reference: bool,
) -> Result<usize, ConvertErrorFromCpp> {
    let function = function.to_string();
    // A position counts the parameters C++ declared, so it skips the receiver
    // - which `self` names instead - and the pointer autocxx adds for a
    // function which builds its result into the caller's storage.
    let declared = || {
        param_details
            .iter()
            .zip(params.iter())
            .enumerate()
            .filter(|(_, (pd, _))| pd.is_declared())
    };
    let not_a_parameter = || ConvertErrorFromCpp::BorrowSourceNotAParameter {
        function: function.clone(),
        parameter: source.to_string(),
    };
    let (index, (pd, param)) = match source {
        BorrowSource::Receiver => param_details
            .iter()
            .zip(params.iter())
            .enumerate()
            .find(|(_, (pd, _))| pd.self_type.is_some())
            .ok_or_else(|| ConvertErrorFromCpp::BorrowSourceHasNoReceiver {
                function: function.clone(),
                parameter: source.to_string(),
            })?,
        BorrowSource::Named(name) => {
            // The receiver of a method made of a non-member operator keeps the
            // name C++ gave that operand.
            let receiver = param_details
                .iter()
                .position(|pd| pd.self_type.is_some())
                .filter(|index| cpp_names.get(*index).and_then(Option::as_deref) == Some(name));
            let index = receiver
                .or_else(|| {
                    find_named_parameter(
                        name,
                        cpp_names,
                        param_details,
                        declared().map(|(index, _)| index),
                    )
                })
                .ok_or_else(not_a_parameter)?;
            (index, (&param_details[index], &params[index]))
        }
        BorrowSource::Position(position) => {
            declared().nth(*position).ok_or_else(not_a_parameter)?
        }
    };
    if !pd.has_lifetime {
        return Err(ConvertErrorFromCpp::BorrowSourceNotAReference {
            function,
            parameter: source.to_string(),
            rust_type: parameter_type_description(param),
        });
    }
    // `has_lifetime` records what C++ declared; whether the caller's borrow
    // actually flows through is the conversion's to say. A parameter the Rust
    // wrapper converts lends C++ something built for the call, which dies with
    // the wrapper's own frame, so a signature returning `'a` from it could
    // never compile. Of the conversions `WholeRustConversion` names, only
    // `FromBytes` - the `impl AsCppStringView` a `const std::string_view&`
    // parameter becomes - can coincide with `has_lifetime` today: `FromStr`,
    // `FromValueParamToPtr`, `FromRValueParamToPtr` and `ToBoxedUpHolder` all
    // belong to by-value or rvalue parameters the check above already refused,
    // and the `PointerRustConversion`s arise only under
    // `unsafe_references_wrapped` (where the directive is inert), for
    // pointers or for a reference to a `volatile` class. Asking "does the
    // Rust side convert at all" covers every one of them, and whatever
    // adapter is added next.
    if pd.conversion.casts_volatile() {
        return Err(ConvertErrorFromCpp::BorrowSourceIsVolatile {
            function,
            parameter: source.to_string(),
        });
    }
    if pd.conversion.rust_work_needed() {
        return Err(ConvertErrorFromCpp::BorrowSourceIsConverted {
            function,
            parameter: source.to_string(),
        });
    }
    if returns_mutable_reference && !pd.is_mutable_reference {
        return Err(ConvertErrorFromCpp::BorrowSourceIsConst {
            function,
            parameter: source.to_string(),
        });
    }
    Ok(index)
}

/// The name C++ declares the parameter at `index` with, where bindgen
/// reported one: not the one it made fit for Rust, `type_` for `type` or
/// `arg1` for an unnamed one.
fn declared_parameter_name(cpp_names: &[Option<String>], index: usize) -> Option<&str> {
    cpp_names.get(index).and_then(|name| name.as_deref())
}

/// The name a parameter reaches Rust under: `type_` for `type`, `arg1` for an
/// unnamed one.
fn rust_parameter_name(pd: &ArgumentAnalysis) -> Option<String> {
    match &pd.name.0 {
        Pat::Ident(id) => Some(id.ident.to_string()),
        _ => None,
    }
}

/// Which of `candidates`, by index, a directive naming a parameter `name`
/// means: the one C++ declares under that name, or else the one reaching Rust
/// under it, which directives written before the C++ names were known use.
/// The C++ name wins where one parameter has it and another reaches Rust as
/// it - `type` beside `type_`.
fn find_named_parameter(
    name: &str,
    cpp_names: &[Option<String>],
    param_details: &[ArgumentAnalysis],
    candidates: impl Iterator<Item = usize> + Clone,
) -> Option<usize> {
    let rust_names: Vec<Option<String>> = param_details.iter().map(rust_parameter_name).collect();
    find_named(name, cpp_names, &rust_names, candidates)
}

/// [`find_named_parameter`], over the names alone.
fn find_named(
    name: &str,
    cpp_names: &[Option<String>],
    rust_names: &[Option<String>],
    candidates: impl Iterator<Item = usize> + Clone,
) -> Option<usize> {
    let named = |names: &[Option<String>], index: usize| {
        names.get(index).and_then(|n| n.as_deref()) == Some(name)
    };
    candidates
        .clone()
        .find(|index| named(cpp_names, *index))
        .or_else(|| {
            candidates
                .into_iter()
                .find(|index| named(rust_names, *index))
        })
}

/// Gives each parameter after the first of a Rust name a numbered one, as
/// bindgen spells C++'s `type` as `type_`, which another parameter may be
/// called. Directives find parameters by their C++ names, which stay.
fn disambiguate_parameter_names(
    names: &mut NameIndex,
    function: &QualifiedName,
    params: &mut Punctuated<FnArg, Comma>,
    details: &mut [ArgumentAnalysis],
) {
    fn ident_of(param: &mut FnArg) -> Option<&mut Ident> {
        match &mut param.0 {
            syn::FnArg::Typed(pt) => match &mut *pt.pat {
                syn::Pat::Ident(pp) => Some(&mut pp.ident),
                _ => None,
            },
            syn::FnArg::Receiver(_) => None,
        }
    }
    let given: Vec<Option<String>> = params
        .iter_mut()
        .map(|param| ident_of(param).map(|ident| ident.to_string()))
        .collect();
    let renamed = unique_parameter_names(names, function, &given);
    for ((param, detail), unique) in params.iter_mut().zip(details.iter_mut()).zip(renamed) {
        let (Some(ident), Some(unique)) = (ident_of(param), unique) else {
            continue;
        };
        *ident = Ident::new(&unique, ident.span());
        detail.name = syn::Pat::Ident(syn::PatIdent {
            attrs: Vec::new(),
            by_ref: None,
            mutability: None,
            ident: ident.clone(),
            subpat: None,
        })
        .into();
    }
}

/// The new name of each parameter of `function` whose Rust name an earlier
/// parameter holds. The parameters' scope is dropped once they are named:
/// nothing reads it afterwards.
fn unique_parameter_names(
    names: &mut NameIndex,
    function: &QualifiedName,
    given: &[Option<String>],
) -> Vec<Option<String>> {
    let scope = Scope::Params(
        function.get_namespace().clone(),
        function.get_final_item().to_string(),
    );
    let spelled = |name: &str| Entry::from_cpp(Kind::Parameter, Phase::Functions, name, Some(name));
    for name in given.iter().flatten() {
        names.reserve(&scope, name, spelled(name));
    }
    let renamed = given
        .iter()
        .map(|name| {
            let name = name.as_deref()?;
            if names.give(&scope, name, spelled(name)) {
                return None;
            }
            let entry = spelled(name).numbered(name, Because::Taken);
            Some(names.allocate_numbered(&scope, name, 1, entry))
        })
        .collect();
    names.forget(&scope);
    renamed
}

/// The name a directive would have been written with to reach this function,
/// for a diagnostic about one: the class in front for a member function, and
/// the namespaces alone for a free one. The name autocxx carries for
/// diagnostics keeps the namespaces and drops the class, which is a name no
/// directive can be written with.
fn directive_name_for(kind: &FnKind, diagnostic_name: &QualifiedName) -> String {
    match kind {
        FnKind::Method { impl_for, .. } | FnKind::TraitMethod { impl_for, .. } => impl_for
            .as_cpp_name()
            .member(diagnostic_name.get_final_item())
            .written(),
        FnKind::Function => diagnostic_name.to_cpp_name(),
    }
}

/// How the generated Rust signature spells a parameter, for a diagnostic which
/// has to say what it is instead of a reference.
fn parameter_type_description(param: &FnArg) -> String {
    match &param.0 {
        syn::FnArg::Typed(pt) => pt.ty.to_token_stream().to_string(),
        syn::FnArg::Receiver(_) => param.to_token_stream().to_string(),
    }
}

impl HasFieldsAndBases for Api<FnPrePhase1> {
    fn name(&self) -> &QualifiedName {
        self.name()
    }

    fn field_and_base_deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        match self {
            Self::Struct {
                analysis:
                    PodAnalysis {
                        field_definition_deps,
                        bases,
                        ..
                    },
                ..
            } => Box::new(field_definition_deps.iter().chain(bases.iter())),
            _ => Box::new(std::iter::empty()),
        }
    }
}

impl HasFieldsAndBases for Api<FnPrePhase3> {
    fn name(&self) -> &QualifiedName {
        self.name()
    }

    fn field_and_base_deps(&self) -> Box<dyn Iterator<Item = &QualifiedName> + '_> {
        match self {
            Self::Struct {
                analysis:
                    PodAndConstructorAnalysis {
                        pod:
                            PodAnalysis {
                                field_definition_deps,
                                bases,
                                ..
                            },
                        ..
                    },
                ..
            } => Box::new(field_definition_deps.iter().chain(bases.iter())),
            _ => Box::new(std::iter::empty()),
        }
    }
}

impl FnAnalyzer<'_> {
    /// Turn down the arrays a signature cannot carry, and let a `std::array`
    /// through.
    ///
    /// Two different refusals, neither of which is about the array standing on
    /// its own: [`denotes_cpp_array_behind_pointer`] is the array autocxx will
    /// not put a pointer to, and [`Self::permissible_array_element`] is the
    /// element which cannot cross by value. A reference is decided before
    /// this, while the marker saying which of the two C++ array types it is
    /// can still be read; see `TypeConverter::check_array_referent`.
    fn check_signature_array(&self, ty: &Type) -> Result<(), ConvertErrorFromCpp> {
        if denotes_cpp_array_behind_pointer(ty) {
            return Err(ConvertErrorFromCpp::CppArrayInSignature(
                ty.to_token_stream().to_string(),
            ));
        }
        if let Some(element) = cpp_array_element(ty) {
            let permissible = matches!(element, Type::Path(path)
                if self.permissible_array_element(&QualifiedName::from_type_path(path)));
            if !permissible {
                return Err(ConvertErrorFromCpp::CppArrayElementNotSupported(
                    ty.to_token_stream().to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Whether `name` may be the element of a `std::array` which crosses the
    /// bridge.
    ///
    /// One of cxx's atoms, which needs nothing further, or a type the bridge
    /// declares under a name of its own which autocxx has already proved
    /// trivially relocatable: the `c_*` newtypes, and any class or enum the
    /// POD analysis passed. Those need the certificate cxx will not write for
    /// an array element, which `array_element_witnesses` supplies.
    ///
    /// The proof is the one `generate_pod!` already rests on, and it is
    /// checked in C++ rather than taken on trust. A POD struct is asserted
    /// `IsRelocatable` by autocxx itself - `generate_pod_assertion` - and an
    /// enum or an `extern_cpp_type!` marked POD is not, so for those the
    /// certificate is what introduces the check: cxx asserts `IsRelocatable`
    /// for every type one names. A class whose destructor does something fails
    /// that assertion and the build stops, unless the C++ has opted into
    /// relocatability by hand with `using IsRelocatable = std::true_type`,
    /// which cxx documents and which is a claim its author has made rather
    /// than one autocxx invented.
    fn permissible_array_element(&self, name: &QualifiedName) -> bool {
        known_types().permissible_within_array(name)
            || known_types().relocatable_newtype(name)
            || (!known_types().is_known_type(name) && self.pod_safe_types.contains(name))
    }
}

/// Stringify a function argument for diagnostics
fn describe_arg(arg: &syn::FnArg) -> String {
    match arg {
        syn::FnArg::Receiver(_) => "the function receiver (this/self paramter)".into(),
        syn::FnArg::Typed(PatType { pat, .. }) => match pat.as_ref() {
            Pat::Ident(pti) => pti.ident.to_string(),
            _ => "another argument we don't know how to describe".into(),
        },
    }
}

#[cfg(test)]
mod parameter_name_tests {
    use super::{find_named, unique_parameter_names};
    use crate::conversion::name_index::{NameIndex, Scope};
    use crate::types::{make_ident, Namespace, QualifiedName};

    /// A later parameter of a name an earlier one holds is numbered, and the
    /// parameters' scope is gone once they are named.
    #[test]
    fn test_parameter_names_leave_no_scope_behind() {
        let mut index = NameIndex::default();
        let function = QualifiedName::new(&Namespace::new(), make_ident("f"));
        let given = names(&[Some("type_"), None, Some("type_")]);
        assert_eq!(
            unique_parameter_names(&mut index, &function, &given),
            names(&[None, None, Some("type_1")])
        );
        assert!(!index.holds_scope(&Scope::Params(Namespace::new(), "f".to_string())));
    }

    fn names(names: &[Option<&str>]) -> Vec<Option<String>> {
        names.iter().map(|n| n.map(str::to_string)).collect()
    }

    /// `f(int type, const int& type_)` reaches Rust as `(type_, type_)`:
    /// `"type_"` is the second parameter's C++ name and the first's Rust one,
    /// and the C++ name wins.
    #[test]
    fn test_the_cpp_name_wins() {
        let cpp = names(&[Some("type"), Some("type_")]);
        let rust = names(&[Some("type_"), Some("type_")]);
        assert_eq!(find_named("type_", &cpp, &rust, 0..2), Some(1));
        assert_eq!(find_named("type", &cpp, &rust, 0..2), Some(0));
    }

    /// The name bindgen gives a parameter still names it: a keyword's
    /// mangled spelling, and an unnamed parameter's generated one.
    #[test]
    fn test_the_rust_name_still_names_a_parameter() {
        let cpp = names(&[Some("fn"), None]);
        let rust = names(&[Some("fn_"), Some("arg1")]);
        assert_eq!(find_named("fn", &cpp, &rust, 0..2), Some(0));
        assert_eq!(find_named("fn_", &cpp, &rust, 0..2), Some(0));
        assert_eq!(find_named("arg1", &cpp, &rust, 0..2), Some(1));
        assert_eq!(find_named("other", &cpp, &rust, 0..2), None);
        // Only the candidates, the declared parameters, are asked.
        assert_eq!(find_named("fn", &cpp, &rust, 1..2), None);
    }
}

#[cfg(test)]
mod operator_name_tests {
    use super::{names_given_to, HashSet, OperatorNames};

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(ToString::to_string).collect()
    }

    /// A later request of a name takes the next numbered form no member
    /// requests, and a requested numbered form keeps its name.
    #[test]
    fn test_names_given_to_skip_requested_names() {
        let requested: Vec<String> = ["f", "f", "f1", "f"].map(String::from).to_vec();
        assert_eq!(names_given_to(&requested), set(&["f", "f2", "f1", "f3"]));
    }

    /// An operator is numbered past the members and the operators before it,
    /// and only a member's name counts as one a member holds.
    #[test]
    fn test_operator_names_are_numbered_past_members_and_operators() {
        let members = set(&["eq", "call1"]);
        let mut names = OperatorNames::past(&members);
        assert!(names.member_holds("eq"));
        assert_eq!(names.allocate("eq"), "eq1");
        assert_eq!(names.allocate("call"), "call");
        assert_eq!(names.allocate("call"), "call2");
        assert!(!names.member_holds("call"));
        assert!(!names.member_holds("eq1"));
    }
}
