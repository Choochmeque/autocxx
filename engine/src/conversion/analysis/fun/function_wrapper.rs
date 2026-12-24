// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use crate::conversion::analysis::fun::signature_check::DeclaredType;
use crate::conversion::analysis::fun::ReceiverMutability;
use crate::conversion::calling_convention::CallingConvention;
use crate::conversion::cpp_name::ClangSpelling;
use crate::conversion::cpp_type::CppType;
use crate::conversion::parse::CppRefQualifier;
use crate::conversion::{ConvertErrorFromCpp, CppEffectiveName};
use crate::cpp_operators::OperatorWithheld;
use crate::minisyn::Ident;
use crate::vendored_bindgen::callbacks::{ComparisonOperator, OverloadedOperator};
use crate::{
    conversion::{
        api::SubclassName,
        type_helpers::{extract_pinned_mutable_reference_type, ptr_is_mut},
    },
    types::{Namespace, QualifiedName},
};
use quote::ToTokens;
use syn::{parse_quote, Type, TypePtr, TypeReference};

/// The raw pointer a `cxx::bridge` declaration carries where the C++ it stands
/// for has a reference, split into the only two things anything asks of it:
/// what it points at, and whether it is mutable.
///
/// Both halves are needed all over the conversion code - to name the C++
/// reference the pointer stands for, to pick between `CppRef` and `CppMutRef`,
/// to build the `Pin<&mut MaybeUninit<T>>` a constructor takes. Deriving them
/// by matching a `syn::Type` at each of those places is what used to make
/// every one of them a potential panic. Derived once, here, they are ordinary
/// fields and every reader of them is a total function.
#[derive(Clone, Debug)]
pub struct BridgePointer {
    pointee: crate::minisyn::Type,
    mutable: bool,
}

impl BridgePointer {
    /// The pointer to `pointee`, mutable or not as `mutable` says.
    pub(crate) fn to(pointee: Type, mutable: bool) -> Self {
        Self {
            pointee: pointee.into(),
            mutable,
        }
    }

    /// The pointer `ty` is, if it is one.
    pub(crate) fn from_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Ptr(TypePtr {
                elem, mutability, ..
            }) => Some(Self::to((**elem).clone(), ptr_is_mut(mutability))),
            _ => None,
        }
    }

    /// What the pointer points at.
    pub(crate) fn pointee(&self) -> &Type {
        &self.pointee
    }

    /// Whether it is a `*mut`, as opposed to a `*const`.
    pub(crate) const fn is_mut(&self) -> bool {
        self.mutable
    }

    /// The pointer type itself, as the `cxx::bridge` declares it.
    pub(crate) fn ty(&self) -> Type {
        let pointee = &self.pointee;
        if self.mutable {
            parse_quote! { *mut #pointee }
        } else {
            parse_quote! { *const #pointee }
        }
    }
}

/// What C++ does with a bridge type which is a raw pointer.
///
/// The four reference variants read the pointee, to spell the C++ reference
/// the pointer stands for. The other three do not, and are here because they
/// occur alongside a pointer anyway - two of them beside a Rust-side
/// conversion which does read it, and one beside no conversion at all. Either
/// way the [`BridgePointer`] is a field of the same
/// [`TypeConversionPolicy::Pointer`] variant, so reading it is a field access
/// rather than a `syn::Type` match with nothing to say when it does not
/// match.
#[derive(Clone, Debug)]
pub enum PointerCppConversion {
    /// C++ takes the pointer exactly as the bridge declares it. Only the Rust
    /// side has anything to do.
    None,
    /// `std::move(*p)`. A move constructor has a move constructor to call, so
    /// `std::move` says exactly what is meant here.
    FromPtrToMove,
    /// `static_cast<T volatile&&>(*p)`: the source of a move constructor
    /// declared `T(volatile T&&)`. `std::move` would leave the source
    /// unqualified, which a constructor template taking `U&&` matches better.
    FromPtrToVolatileMove,
    /// Ignored in the sense that it isn't passed into the C++ function: the
    /// pointer a placement-new return is constructed into.
    IgnoredPlacementPtrParameter,
    /// `(*p)`: the underlying C++ function asked for a reference, and the
    /// bridge carries the pointer which stands for it.
    FromPointerToReference,
    /// `&r`: C++ produced a reference, and the bridge carries the pointer
    /// which stands for it.
    FromReferenceToPointer,
    /// The rvalue-reference counterparts of the two above, for a C++ function
    /// declared `T&&`. The type converter turns such a return into the same
    /// pointer it makes of a `T&`, and nothing in Rust spells the difference,
    /// so these two carry it instead.
    FromPointerToRValueReference,
    FromRValueReferenceToPointer,
    /// `const_cast<T*>(p)`: C++ returned a `volatile T*` and the bridge carries
    /// the unqualified pointer. The qualifier cannot be dropped implicitly, and
    /// the bridge has no way to spell it, so the wrapper casts it away and the
    /// Rust side restores the discipline by handing over an
    /// `autocxx::VolatilePtr<T>` rather than a raw pointer.
    FromVolatilePointerToPointer,
    /// The same for a `volatile T&` return, which reaches the bridge as the
    /// pointer standing for it: `const_cast<T*>(::std::addressof(r))`.
    FromVolatileReferenceToPointer,
    /// `static_cast<T volatile*>(p)`, for a parameter. The qualifier would be
    /// added back implicitly by the call, but only *after* overload resolution
    /// has chosen which function to call - so where a name has both a
    /// `volatile`-pointee overload and a plain one, the unqualified argument
    /// picks the plain one and the binding for the other silently calls it. The
    /// cast makes the choice before resolution sees it.
    FromPointerToVolatilePointer,
    /// The same for a `volatile T&` parameter:
    /// `static_cast<T volatile&>(*p)`.
    FromPointerToVolatileReference,
}

impl PointerCppConversion {
    /// If we've found a function which does X to its parameter, what is the
    /// opposite of X? This is used for subclasses where calls from Rust to C++
    /// might also involve calls from C++ to Rust.
    ///
    /// `None` where there is no such thing - see
    /// [`TypeConversionPolicy::inverse`].
    const fn inverse(&self) -> Option<Self> {
        Some(match self {
            // Changes no type, so has no opposite to perform on the way back.
            Self::None => Self::None,
            Self::FromPointerToReference => Self::FromReferenceToPointer,
            Self::FromReferenceToPointer => Self::FromPointerToReference,
            Self::FromPointerToRValueReference => Self::FromRValueReferenceToPointer,
            Self::FromRValueReferenceToPointer => Self::FromPointerToRValueReference,
            // Moving out of the pointer, and leaving a parameter out of the
            // call altogether, are things the wrapper does on the way into
            // C++. Neither describes a change of type which the way back could
            // undo, and neither has ever been asked to.
            Self::FromPtrToMove
            | Self::FromPtrToVolatileMove
            | Self::IgnoredPlacementPtrParameter => {
                return Option::None;
            }
            // Casting a qualifier away has no opposite a wrapper could
            // perform: putting `volatile` back would be inventing a promise
            // about storage rather than restoring one. Asking yields
            // `NonInvertibleConversion`, which is the honest answer for a
            // subclass peer overriding such a method.
            Self::FromVolatilePointerToPointer
            | Self::FromVolatileReferenceToPointer
            | Self::FromPointerToVolatilePointer
            | Self::FromPointerToVolatileReference => return Option::None,
        })
    }
}

/// What Rust does with a bridge type which is a raw pointer.
///
/// All but the identity read the pointee, the mutability, or both: to build
/// the `Pin<&mut MaybeUninit<T>>` a constructor takes, or to pick between
/// `CppRef` and `CppMutRef`. See [`PointerCppConversion`] for where they get
/// it.
#[derive(Clone, Debug)]
pub enum PointerRustConversion {
    /// The pointer crosses as it is.
    None,
    FromPinMaybeUninitToPtr,
    FromPinMoveRefToPtr,
    FromTypeToPtr,
    FromPlacementParamToNewReturn,
    FromReferenceWrapperToPointer,
    FromPointerToReferenceWrapper,
    /// `autocxx::VolatilePtr<T>` in the wrapper's signature, the bare pointer
    /// on the bridge. C++ wrote `volatile` on what this points at, and Rust
    /// states volatility in the access rather than in a type, so an ordinary
    /// `*mut T` here would be read with an ordinary load. These two carry the
    /// handle which only reads and writes volatilely.
    FromVolatilePtrToPointer,
    FromPointerToVolatilePtr,
    /// `&T` or `Pin<&mut T>` in the wrapper's signature, the pointer standing
    /// for it on the bridge, for a reference the wrapper's C++ has to cast
    /// before the call: see [`PointerCppConversion::FromPointerToVolatileReference`].
    FromReferenceToPointer,
}

/// A Rust-side conversion which the caller of `convert_fn_arg` insists on for
/// a parameter, whatever the parameter's type would otherwise have earned it.
///
/// All but one of them need the parameter to reach the `cxx::bridge` as a
/// pointer, which is what [`PointerRustConversion`] already says.
/// [`Self::Identity`] is the odd one out, forced not because it converts
/// anything but because naming a conversion at all is how a caller says "leave
/// this parameter alone" - see the copy constructor's source parameter, which
/// has to stay a `&T` even under `ReferencesWrappedAllFunctionsSafe`.
#[derive(Clone, Debug)]
pub enum ForcedRustConversion {
    Pointer(PointerRustConversion),
    Identity,
}

impl ForcedRustConversion {
    /// This conversion, for a parameter the `cxx::bridge` carries as a
    /// pointer.
    pub(crate) const fn on_pointer(self) -> PointerRustConversion {
        match self {
            Self::Pointer(conversion) => conversion,
            Self::Identity => PointerRustConversion::None,
        }
    }

    /// This conversion, for a parameter the `cxx::bridge` carries whole.
    ///
    /// Only the identity conversion can be that. The rest read a pointee, so a
    /// caller asking for one where the type converter produced no pointer is
    /// an autocxx bug, and used to be a panic several files later in codegen.
    pub(crate) fn on_whole(self, ty: &Type) -> Result<WholeRustConversion, ConvertErrorFromCpp> {
        match self {
            Self::Identity => Ok(WholeRustConversion::None),
            Self::Pointer(_) => Err(ConvertErrorFromCpp::ParameterWasNotAPointer(
                ty.to_token_stream().to_string(),
            )),
        }
    }
}

/// What C++ does with a bridge type which nothing takes apart.
#[derive(Clone, Debug)]
pub enum WholeCppConversion {
    None,
    Move,
    /// Hand a by-value parameter on to the real function with
    /// `autocxx_move_or_copy`, which prefers a move and settles for a copy.
    ///
    /// Unlike every other variant this changes no type - the wrapper's
    /// parameter and the function's are the same - so it is not by itself a
    /// reason to generate a wrapper at all (see
    /// [`TypeConversionPolicy::cpp_work_needed`]). It only says how a wrapper
    /// which exists anyway should spell the hand-over. See google/autocxx#1252.
    MoveOrCopy,
    /// A subclass's view of a `std::unique_ptr<T>&&` or `std::shared_ptr<T>&&`
    /// parameter of a virtual method, which the bridge carries as a reference
    /// to the pointer (`ty` is `&mut UniquePtr<T>`, or `&UniquePtr<T>` where
    /// `is_const`). The `_super` helper takes that reference and moves from it
    /// into the superclass method, which decides whether to take the pointer,
    /// as it would for any C++ caller.
    RValueReferenceThroughReference {
        is_const: bool,
    },
    /// The way back: the peer's override declares the rvalue reference the
    /// method does and hands Rust a reference to the caller's pointer.
    ReferenceFromRValueReference {
        is_const: bool,
    },
    FromUniquePtrToValue,
    FromPtrToValue,
    /// `static_cast<T&&>(*p)`, or `const T&&` where `is_const`: an rvalue
    /// reference parameter, handed exactly the type it declares so that a
    /// sibling overload differing in constness is not chosen instead.
    FromPtrToRValueReference {
        is_const: bool,
    },
    /// `direct_new` spells the wrapper's body `std::unique_ptr<T>(new
    /// T(call))` rather than `std::make_unique<T>(call)`, so that the call's
    /// result initializes the new object without a move (guaranteed from
    /// C++17). Set for a `std::map` specialization only, whose move constructor
    /// allocates on MSVC.
    FromValueToUniquePtr {
        direct_new: bool,
    },
    FromReturnValueToPlacementPtr,
    /// Build a `std::string_view` over bytes Rust lent for this call, which
    /// the bridge carries as the `rust::Slice<const uint8_t>` cxx spells a
    /// `&[u8]` as.
    ///
    /// The view borrows the caller's storage and is destroyed with the
    /// wrapper's own parameter, so it is only ever the argument of the call
    /// the wrapper makes. Parameters only: see
    /// [`ConvertErrorFromCpp::StringViewOutOfCpp`] for why nothing goes the
    /// other way.
    ///
    /// [`ConvertErrorFromCpp::StringViewOutOfCpp`]:
    ///     crate::conversion::ConvertErrorFromCpp::StringViewOutOfCpp
    ///
    /// `by_reference` for a `const std::string_view&` parameter, which is
    /// handed the view as a `const` lvalue: a temporary would bind a
    /// `std::string_view&&` sibling better.
    FromRustBytesToStringView {
        by_reference: bool,
    },
    /// Build the `std::function` a parameter takes from the boxed Rust
    /// closure the bridge carries, through the copyable C++ callable of
    /// [`ClosureGlue::callable`]. Pairs with
    /// [`WholeRustConversion::FromClosure`].
    FromBoxToCallable(Box<ClosureGlue>),
    /// `reinterpret_cast` the `void*` the bridge carries to the function
    /// pointer type a parameter declares, spelled exactly: see
    /// [`crate::conversion::parse::FunctionSignature::pointer`]. Pairs with
    /// [`WholeRustConversion::FromFunctionPointer`] and
    /// [`WholeRustConversion::FromStatelessClosure`].
    FromVoidPtrToFunctionPointer(ClangSpelling),
    /// `reinterpret_cast` a returned function pointer, of the type spelled
    /// here, to the `void*` the bridge carries. Pairs with
    /// [`WholeRustConversion::ToFunctionPointer`].
    FromFunctionPointerToVoidPtr(ClangSpelling),
}

/// What one `std::function` signature needs in one bridge, shared by every
/// function taking a closure of that signature: a Rust type holding the
/// boxed closure, an `extern "Rust"` trampoline calling it and a copyable C++
/// callable which owns the holder and calls the trampoline.
#[derive(Clone, Debug)]
pub struct ClosureGlue {
    /// The holder's name; the trampoline and the callable are named after it.
    /// Unique to the bridge, so two bridges with one signature still link.
    pub(crate) holder: String,
    /// The closure's parameters, as the Rust side of a call into C++ takes
    /// each of these types.
    pub(crate) params: Vec<crate::minisyn::Type>,
    /// What the closure returns, `None` for `void`.
    pub(crate) ret: Option<crate::minisyn::Type>,
}

impl ClosureGlue {
    /// The generic function which takes a closure capturing nothing and
    /// returns the address of [`Self::stateless_trampoline`] for its type.
    pub(crate) fn stateless_erase(&self) -> String {
        crate::conversion::generated_names::companion(&self.holder, "stateless")
    }

    /// The generic `extern "C"` function C++ calls through a function
    /// pointer, which calls the closure of its type parameter.
    pub(crate) fn stateless_trampoline(&self) -> String {
        crate::conversion::generated_names::companion(&self.holder, "stateless_call")
    }

    /// Whether the closure returns a raw pointer, which C++ goes on to use:
    /// that makes passing the closure `unsafe`, as passing C++ a raw
    /// pointer is.
    pub(crate) const fn returns_pointer(&self) -> bool {
        matches!(&self.ret, Some(crate::minisyn::Type(Type::Ptr(_))))
    }

    /// The `extern "Rust"` function calling the closure.
    pub(crate) fn trampoline(&self) -> String {
        crate::conversion::generated_names::companion(&self.holder, "call")
    }

    /// The C++ callable a `std::function` is built from.
    pub(crate) fn callable(&self) -> String {
        crate::conversion::generated_names::companion(&self.holder, "callable")
    }

    /// Whether a parameter is a raw pointer, which cxx accepts in an
    /// `extern "Rust"` function only if it is declared `unsafe`.
    pub(crate) fn takes_pointer(&self) -> bool {
        self.params
            .iter()
            .any(|ty| matches!(ty, crate::minisyn::Type(Type::Ptr(_))))
    }
}

/// A function pointer parameter and the `void*` C++ hands back to it, which
/// a `callback!` directive pairs: Rust passes one closure for the two. The
/// closure is reached through the context, so it may capture state; the
/// trampoline C++ calls takes the context in its own parameter `slot`.
///
/// Named after the holder of [`ClosureGlue`] for the callback's whole
/// signature, the context included, and the slot: two callbacks of one Rust
/// signature with their context in different places need different
/// trampolines.
#[derive(Clone, Debug)]
pub struct ContextGlue {
    /// The callback's whole signature, the context included.
    pub(crate) glue: ClosureGlue,
    /// Which of the callback's parameters the context arrives in.
    pub(crate) slot: usize,
    pub(crate) scope: autocxx_parser::CallbackScope,
    /// What the destroy function of a `scope = notified` directive takes:
    /// the context, `void*` or `const void*`.
    pub(crate) destroy: Option<crate::minisyn::Type>,
}

impl ContextGlue {
    /// The parameters the closure takes: the callback's, less the context.
    pub(crate) fn visible_params(&self) -> Vec<crate::minisyn::Type> {
        self.glue
            .params
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.slot)
            .map(|(_, ty)| ty.clone())
            .collect()
    }

    fn role(&self, what: &str) -> String {
        crate::conversion::generated_names::companion(
            &self.glue.holder,
            &format!("context{}_{}{what}", self.slot, self.scope),
        )
    }

    /// The generic `extern "C"` function C++ calls as the callback, which
    /// finds the closure through the context.
    pub(crate) fn trampoline(&self) -> String {
        self.role("")
    }

    /// The generic function which makes the trampoline's address and the
    /// context for one closure, and the destroy function's address where
    /// there is one.
    pub(crate) fn pass(&self) -> String {
        self.role(&format!("_pass{}", self.destroy_suffix()))
    }

    /// The generic `extern "C"` function C++ calls as the destroy function.
    pub(crate) fn destroy(&self) -> String {
        self.role(&format!("_destroy{}", self.destroy_suffix()))
    }

    const fn destroy_suffix(&self) -> &'static str {
        match &self.destroy {
            Some(crate::minisyn::Type(Type::Ptr(ptr)))
                if !matches!(ptr.mutability, syn::PointerMutability::Mut(_)) =>
            {
                "_const"
            }
            _ => "",
        }
    }

    /// Whether the closure returns a raw pointer, which C++ goes on to use.
    pub(crate) const fn returns_pointer(&self) -> bool {
        self.glue.returns_pointer()
    }
}

impl WholeCppConversion {
    /// As [`PointerCppConversion::inverse`].
    const fn inverse(&self) -> Option<Self> {
        Some(match self {
            // `None` changes no type and has nothing to undo.
            //
            // `MoveOrCopy` changes no type either, and inverts to `None`,
            // which is what it has always done and not obviously right: a
            // subclass peer's override of a method taking one of these hands
            // its own by-value parameter on bare, which asks for a copy
            // constructor, and a POD which declares its own move constructor
            // has none - google/autocxx#1252 is that same missing constructor
            // on the other side of the call. Answering `MoveOrCopy` would ask
            // for `::autocxx_move_or_copy` instead and cover both, but it
            // would also rewrite the C++ generated for every override which
            // takes an ordinary copyable POD.
            Self::None | Self::MoveOrCopy => Self::None,
            Self::FromUniquePtrToValue
            | Self::FromPtrToValue
            | Self::FromPtrToRValueReference { .. } => {
                Self::FromValueToUniquePtr { direct_new: false }
            }
            Self::FromValueToUniquePtr { .. } => Self::FromUniquePtrToValue,
            // `Move` changes no type either, but it is not the same as nothing:
            // it is what a by-value parameter of a type with no copy
            // constructor gets, and handing one of those on without the
            // `std::move` asks for the copy constructor it does not have. The
            // way back is a subclass peer's override receiving such a value and
            // passing it to Rust, which needs the move for the same reason.
            Self::Move => Self::Move,
            Self::RValueReferenceThroughReference { is_const } => {
                Self::ReferenceFromRValueReference {
                    is_const: *is_const,
                }
            }
            Self::ReferenceFromRValueReference { is_const } => {
                Self::RValueReferenceThroughReference {
                    is_const: *is_const,
                }
            }
            // Placement new is the wrapper constructing its result into a
            // pointer the caller supplied, which is a shape the way back does
            // not have: a subclass peer's override returns its value.
            Self::FromReturnValueToPlacementPtr => return Option::None,
            // The way back would hand Rust a `&[u8]` over characters C++ owns,
            // for as long as Rust cared to keep it - the borrow this direction
            // is safe precisely because it does not outlive the call. A
            // subclass whose override takes a `std::string_view` is therefore
            // turned down rather than given one, by the same reasoning which
            // refuses a `string_view` return.
            Self::FromRustBytesToStringView { .. } => return Option::None,
            // The way back would be a `std::function` handed to a subclass
            // override, which would have to become a Rust value; nothing
            // makes one yet.
            Self::FromBoxToCallable(_) => return Option::None,
            // Likewise a function pointer handed to an override, which would
            // reach Rust as a raw pointer to a callback Rust has no signature
            // check on.
            Self::FromVoidPtrToFunctionPointer(_) | Self::FromFunctionPointerToVoidPtr(_) => {
                return Option::None
            }
        })
    }
}

/// What Rust does with a bridge type which nothing takes apart.
#[derive(Clone, Debug)]
pub enum WholeRustConversion {
    None,
    FromStr,
    /// Lend the bytes of whatever the caller passed - a `&str`, a `&[u8]`, a
    /// C++ string - to the `std::string_view` the C++ wrapper builds. Pairs
    /// with [`WholeCppConversion::FromRustBytesToStringView`].
    FromBytes,
    /// Box up a subclass's holder; the flag says whether the subclass is
    /// `sync`, which decides the holder's type.
    ToBoxedUpHolder(SubclassName, bool),
    FromValueParamToPtr,
    FromRValueParamToPtr,
    /// Take an `impl Fn(..) + Send + Sync + 'static` and box it into the
    /// holder of [`ClosureGlue::holder`]. Pairs with
    /// [`WholeCppConversion::FromBoxToCallable`].
    FromClosure(Box<ClosureGlue>),
    /// Take the `Option<unsafe extern "C" fn(..)>` this holds and pass its
    /// address, or null for `None`. Pairs with
    /// [`WholeCppConversion::FromVoidPtrToFunctionPointer`].
    FromFunctionPointer(Box<crate::minisyn::Type>),
    /// Take a closure which captures nothing and pass the address of the
    /// `extern "C"` trampoline calling it: see
    /// [`ClosureGlue::stateless_erase`]. Pairs with
    /// [`WholeCppConversion::FromVoidPtrToFunctionPointer`].
    FromStatelessClosure(Box<ClosureGlue>),
    /// Take the non-null `unsafe extern "C" fn(..)` this holds and pass its
    /// address. Pairs with
    /// [`WholeCppConversion::FromVoidPtrToFunctionPointer`].
    FromNonNullFunctionPointer(Box<crate::minisyn::Type>),
    /// Make the `Option<unsafe extern "C" fn(..)>` this holds, the second
    /// type, of the returned address: `None` for null. Pairs with
    /// [`WholeCppConversion::FromFunctionPointerToVoidPtr`].
    ToFunctionPointer(Box<(crate::minisyn::Type, crate::minisyn::Type)>),
    /// Take a closure, which may capture state, for a callback a `callback!`
    /// directive pairs with a context: pass the trampoline's address, and
    /// make the context the parameter of [`Self::CallbackContext`] passes.
    /// Pairs with [`WholeCppConversion::FromVoidPtrToFunctionPointer`].
    FromContextClosure(Box<ContextGlue>),
    /// Pass the context [`Self::FromContextClosure`] made for the function's
    /// callback parameter. The caller writes no argument for it.
    CallbackContext,
    /// Pass the destroy function [`Self::FromContextClosure`] made for the
    /// function's callback parameter. The caller writes no argument for it.
    /// Pairs with [`WholeCppConversion::FromVoidPtrToFunctionPointer`].
    CallbackDestroy,
}

/// The pointer standing for a C++ reference which a function returns, out of
/// whatever the type converter made of that reference.
///
/// There are three shapes to meet, and which one arrives depends on the
/// unsafety policy and on whether the reference is mutable: the raw pointer the
/// converter makes of a `T&` when nothing else claims it, the `&T` it makes of
/// a const reference, and the `Pin<&mut T>` it makes of a mutable one. All
/// three name the same C++ reference, and everything downstream wants it as the
/// pointer the `cxx::bridge` will carry, so this is the one place which knows
/// how to read each of them.
///
/// Nothing else is a C++ reference return, so anything else is an autocxx bug
/// and says so rather than crashing: the two callers are both building a
/// conversion inside a fallible analysis, so a refusal reaches the user as the
/// function being left out with a reason attached.
fn reference_return_as_pointer(ty: &Type) -> Result<BridgePointer, ConvertErrorFromCpp> {
    match ty {
        Type::Reference(TypeReference {
            elem, mutability, ..
        }) => Some(BridgePointer::to((**elem).clone(), mutability.is_some())),
        Type::Path(tp) => extract_pinned_mutable_reference_type(tp)
            .map(|unwrapped| BridgePointer::to(unwrapped.clone(), true)),
        _ => BridgePointer::from_type(ty),
    }
    .ok_or_else(|| ConvertErrorFromCpp::UnexpectedReferenceReturn(ty.to_token_stream().to_string()))
}

/// A policy for converting types. Conversion may occur on both the Rust and
/// C++ side. The most complex example is a C++ function which takes
/// `std::string` by value, which might do this:
/// * Client Rust code: `&str`
/// * Rust wrapper function: converts `&str` to `UniquePtr<CxxString>`
/// * `cxx::bridge` mod: refers to `UniquePtr<CxxString>`
/// * C++ wrapper function converts `std::unique_ptr<std::string>` to just
///   `std::string`
/// * Finally, the actual C++ API receives a `std::string` by value.
///
/// The implementation here is distributed across this file, and
/// `function_wrapper_rs` and `function_wrapper_cpp`.
///
/// The split between the two variants is the one thing the conversions
/// disagree about: whether anything has to look inside the type. Several of
/// them do - to name the C++ reference a pointer stands for, to wrap that
/// pointer in a `CppRef`, to build the `Pin<&mut MaybeUninit<T>>` a
/// constructor takes - and every one of those used to re-derive the pointee by
/// matching a `syn::Type` which it had no way of knowing was a pointer, and
/// panicked several files from the mistake when it was not. Those conversions
/// live in [`Self::Pointer`], which holds a [`BridgePointer`] and so cannot be
/// built without one; the rest live in [`Self::Whole`], which holds the type
/// and hands it on entire.
#[derive(Clone, Debug)]
pub enum TypeConversionPolicy {
    /// A raw pointer, kept as the pointee and the mutability so that the
    /// conversions which read those can. Not every pairing here does read
    /// them, since an ordinary `T*` parameter which neither side converts is a
    /// `Pointer` too, but every conversion which could is in this variant.
    Pointer {
        pointer: BridgePointer,
        cpp: PointerCppConversion,
        rust: PointerRustConversion,
    },
    /// A type which neither side takes apart, so it is kept whole. It may
    /// itself be a pointer: a function returning a `T*` converts nothing and
    /// gets one of these.
    Whole {
        ty: crate::minisyn::Type,
        cpp: WholeCppConversion,
        rust: WholeRustConversion,
    },
}

impl TypeConversionPolicy {
    /// A type which crosses unchanged: neither side has anything to do.
    pub(crate) fn new_unconverted(ty: Type) -> Self {
        Self::whole(ty, WholeCppConversion::None, WholeRustConversion::None)
    }

    /// A conversion of a type which is handed on entire.
    pub(crate) fn whole(ty: Type, cpp: WholeCppConversion, rust: WholeRustConversion) -> Self {
        Self::Whole {
            ty: ty.into(),
            cpp,
            rust,
        }
    }

    /// A conversion of a pointer which one side or the other reads.
    pub(crate) const fn pointer(
        pointer: BridgePointer,
        cpp: PointerCppConversion,
        rust: PointerRustConversion,
    ) -> Self {
        Self::Pointer { pointer, cpp, rust }
    }

    /// The unwrapped type this conversion is about: the pointer for
    /// [`Self::Pointer`], and whatever [`Self::Whole`] was built with.
    ///
    /// That is often what the `cxx::bridge` declaration carries, but not
    /// always: the three conversions between a value and something holding it
    /// put something else there, `UniquePtr<T>` for a `T` handed over as a
    /// `std::unique_ptr` and `*mut T` for one handed over as a pointer.
    /// [`Self::converted_rust_type`] and [`Self::unconverted_rust_type`] are
    /// what the bridge is written from, and each of those answers this for
    /// every conversion but its own.
    pub(crate) fn cxxbridge_type(&self) -> Type {
        match self {
            Self::Pointer { pointer, .. } => pointer.ty(),
            Self::Whole { ty, .. } => ty.clone().into(),
        }
    }

    /// The value of a C++ function which returns a reference, under
    /// `ReferencesWrappedAllFunctionsSafe`, which wants Rust to receive a
    /// `CppRef`/`CppMutRef` rather than the raw pointer the bridge carries.
    pub(crate) fn return_reference_into_wrapper(ty: &Type) -> Result<Self, ConvertErrorFromCpp> {
        Ok(Self::pointer(
            reference_return_as_pointer(ty)?,
            PointerCppConversion::FromReferenceToPointer,
            PointerRustConversion::FromPointerToReferenceWrapper,
        ))
    }

    /// The return value of a C++ function declared `T&&`, which by the time
    /// it gets here is the same `*mut T`/`*const T` the type converter makes
    /// of a `T&`. Only the conversion remembers which of the two C++ wrote,
    /// and a subclass peer's override has to repeat the superclass's spelling
    /// exactly or it overrides nothing and does not compile.
    ///
    /// `wrap` asks for the pointer to be a `CppRef`/`CppMutRef` on the Rust
    /// side, which is what `ReferencesWrappedAllFunctionsSafe` wants for the
    /// same reason it wants one for a returned `T&`: whoever implements the
    /// override should not have to produce a raw pointer in a mode whose
    /// whole point is that safe Rust never handles one. The wrapper says
    /// "a C++ reference to a T" and no more; that C++ may move out of the
    /// referent, which is what the extra `&` means, is between the override
    /// and the header it is implementing, exactly as it is in C++.
    pub(crate) fn return_rvalue_reference(
        ty: &Type,
        wrap: bool,
    ) -> Result<Self, ConvertErrorFromCpp> {
        Ok(Self::pointer(
            reference_return_as_pointer(ty)?,
            PointerCppConversion::FromRValueReferenceToPointer,
            if wrap {
                PointerRustConversion::FromPointerToReferenceWrapper
            } else {
                PointerRustConversion::None
            },
        ))
    }

    /// A `std::function` parameter passed a Rust closure: the bridge carries
    /// `Box<Holder>`.
    pub(crate) fn closure(glue: ClosureGlue) -> Self {
        let holder = crate::types::make_ident(&glue.holder);
        Self::whole(
            parse_quote! { Box<output::#holder> },
            WholeCppConversion::FromBoxToCallable(Box::new(glue.clone())),
            WholeRustConversion::FromClosure(Box::new(glue)),
        )
    }

    /// A function pointer parameter passed a Rust function or a closure
    /// capturing nothing: the bridge carries the `void*` `carrier`, which
    /// C++ casts to `cpp`.
    pub(crate) fn stateless_closure(carrier: Type, glue: ClosureGlue, cpp: ClangSpelling) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
            WholeRustConversion::FromStatelessClosure(Box::new(glue)),
        )
    }

    /// A function pointer parameter passed `raw`, the
    /// `Option<unsafe extern "C" fn(..)>` C++'s type is in Rust.
    pub(crate) fn raw_function_pointer(carrier: Type, raw: Type, cpp: ClangSpelling) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
            WholeRustConversion::FromFunctionPointer(Box::new(raw.into())),
        )
    }

    /// A function pointer returned: the bridge carries the `void*`
    /// `carrier`, which Rust makes into `raw`, the
    /// `Option<unsafe extern "C" fn(..)>` of the function type `function`.
    pub(crate) fn function_pointer_return(
        carrier: Type,
        raw: Type,
        function: Type,
        cpp: ClangSpelling,
    ) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromFunctionPointerToVoidPtr(cpp),
            WholeRustConversion::ToFunctionPointer(Box::new((raw.into(), function.into()))),
        )
    }

    /// A function pointer parameter passed `function`, a non-null
    /// `unsafe extern "C" fn(..)`.
    pub(crate) fn non_null_function_pointer(
        carrier: Type,
        function: Type,
        cpp: ClangSpelling,
    ) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
            WholeRustConversion::FromNonNullFunctionPointer(Box::new(function.into())),
        )
    }

    /// The glue this parameter needs, if it is a function pointer passed a
    /// closure capturing nothing.
    pub(crate) fn stateless_closure_glue(&self) -> Option<&ClosureGlue> {
        match self {
            Self::Whole {
                rust: WholeRustConversion::FromStatelessClosure(glue),
                ..
            } => Some(glue),
            _ => None,
        }
    }

    /// A function pointer parameter passed a closure reaching its state
    /// through a context: the bridge carries the `void*` `carrier`, which
    /// C++ casts to `cpp`.
    pub(crate) fn context_closure(carrier: Type, glue: ContextGlue, cpp: ClangSpelling) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
            WholeRustConversion::FromContextClosure(Box::new(glue)),
        )
    }

    /// The `void*` parameter carrying the context of the function's callback
    /// parameter, which the bridge carries as `carrier`.
    pub(crate) fn callback_context(carrier: Type) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::None,
            WholeRustConversion::CallbackContext,
        )
    }

    /// The function pointer type this parameter is cast to, spelled exactly.
    pub(crate) fn function_pointer_cpp(&self) -> Option<&str> {
        match self {
            Self::Whole {
                cpp: WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
                ..
            } => Some(cpp.as_str()),
            _ => None,
        }
    }

    /// The destroy function parameter of a `scope = notified` callback,
    /// which the bridge carries as `carrier` and C++ casts to `cpp`.
    pub(crate) fn callback_destroy(carrier: Type, cpp: ClangSpelling) -> Self {
        Self::whole(
            carrier,
            WholeCppConversion::FromVoidPtrToFunctionPointer(cpp),
            WholeRustConversion::CallbackDestroy,
        )
    }

    /// Whether a `callback!` directive pairs this parameter: the callback,
    /// its context or its destroy function.
    pub(crate) const fn is_paired_by_callback_directive(&self) -> bool {
        matches!(
            self,
            Self::Whole {
                rust: WholeRustConversion::FromContextClosure(_)
                    | WholeRustConversion::CallbackContext
                    | WholeRustConversion::CallbackDestroy,
                ..
            }
        )
    }

    /// The glue this parameter needs, if it is a callback passed a closure
    /// through a context.
    pub(crate) fn context_closure_glue(&self) -> Option<&ContextGlue> {
        match self {
            Self::Whole {
                rust: WholeRustConversion::FromContextClosure(glue),
                ..
            } => Some(glue),
            _ => None,
        }
    }

    /// Whether this parameter is a function pointer, by either entry point,
    /// or this return one.
    pub(crate) const fn is_function_pointer(&self) -> bool {
        matches!(
            self,
            Self::Whole {
                cpp: WholeCppConversion::FromVoidPtrToFunctionPointer(_)
                    | WholeCppConversion::FromFunctionPointerToVoidPtr(_),
                ..
            }
        )
    }

    /// The closure glue this parameter needs, if it is passed a closure.
    pub(crate) fn closure_glue(&self) -> Option<&ClosureGlue> {
        match self {
            Self::Whole {
                cpp: WholeCppConversion::FromBoxToCallable(glue),
                ..
            } => Some(glue),
            _ => None,
        }
    }

    pub(crate) fn new_to_unique_ptr(ty: Type) -> Self {
        Self::whole(
            ty,
            WholeCppConversion::FromValueToUniquePtr { direct_new: false },
            WholeRustConversion::None,
        )
    }

    /// A `std::map` specialization returned by value: see
    /// [`WholeCppConversion::FromValueToUniquePtr`].
    pub(crate) fn new_map_to_unique_ptr(ty: Type) -> Self {
        Self::whole(
            ty,
            WholeCppConversion::FromValueToUniquePtr { direct_new: true },
            WholeRustConversion::None,
        )
    }

    pub(crate) fn new_for_placement_return(ty: Type) -> Self {
        Self::whole(
            ty,
            WholeCppConversion::FromReturnValueToPlacementPtr,
            // Rust conversion is marked as none here, since this policy
            // will be applied to the return value, and the Rust-side
            // shenanigans applies to the placement new *parameter*
            WholeRustConversion::None,
        )
    }

    /// Whether this conversion is a reason to generate a C++ wrapper function.
    ///
    /// [`WholeCppConversion::MoveOrCopy`] is not: it changes no type, so cxx
    /// can hand the parameter over by itself perfectly well. It only has
    /// something to say once a wrapper exists for some other reason.
    /// Whether this parameter is an address whose pointee C++ qualified
    /// `volatile`. Such a parameter needs the C++ wrapper even though its own
    /// conversion is Rust-side only: without one, cxx takes the address of the
    /// C++ function against a bridge signature which cannot spell the
    /// qualifier.
    pub(crate) const fn pointee_was_volatile(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                rust: PointerRustConversion::FromVolatilePtrToPointer,
                ..
            }
        )
    }

    pub(crate) const fn cpp_work_needed(&self) -> bool {
        match self {
            Self::Pointer { cpp, .. } => !matches!(cpp, PointerCppConversion::None),
            // The bridge's reference is what the `_super` helper takes, so
            // only the helper's own body, which moves from it, does any work.
            Self::Whole { cpp, .. } => !matches!(
                cpp,
                WholeCppConversion::None
                    | WholeCppConversion::MoveOrCopy
                    | WholeCppConversion::RValueReferenceThroughReference { .. }
            ),
        }
    }

    pub(crate) fn unconverted_rust_type(&self) -> Type {
        match self {
            Self::Whole {
                ty,
                cpp: WholeCppConversion::FromValueToUniquePtr { .. },
                ..
            } => unique_ptr_of(ty),
            _ => self.cxxbridge_type(),
        }
    }

    pub(crate) fn converted_rust_type(&self) -> Type {
        match self {
            Self::Whole {
                ty,
                cpp: WholeCppConversion::FromUniquePtrToValue,
                ..
            } => unique_ptr_of(ty),
            // The bridge carries the bytes, not the view built from them.
            Self::Whole {
                cpp: WholeCppConversion::FromRustBytesToStringView { .. },
                ..
            } => parse_quote! { &[u8] },
            Self::Whole {
                ty,
                cpp:
                    WholeCppConversion::FromPtrToValue
                    | WholeCppConversion::FromPtrToRValueReference { .. },
                ..
            } => parse_quote! { *mut #ty },
            _ => self.cxxbridge_type(),
        }
    }

    /// Whether the bridge takes a reference the Rust wrapper makes for the
    /// call: the bytes of a `std::string_view`, by value or not.
    pub(crate) const fn borrowed_for_the_call(&self) -> bool {
        matches!(
            self,
            Self::Whole {
                cpp: WholeCppConversion::FromRustBytesToStringView { .. },
                ..
            }
        )
    }

    pub(crate) const fn rust_work_needed(&self) -> bool {
        match self {
            Self::Pointer { rust, .. } => !matches!(rust, PointerRustConversion::None),
            Self::Whole { rust, .. } => !matches!(rust, WholeRustConversion::None),
        }
    }

    /// Subclass support involves calls from Rust -> C++, but
    /// also from C++ -> Rust. Work out the correct argument conversion
    /// type for the latter call, when given the former.
    ///
    /// `None` for the handful of C++-side conversions which have no opposite,
    /// which is not the same as inverting to nothing: a wrapper which moves
    /// out of its parameter, leaves it out of the call, or constructs its
    /// result into a caller's pointer describes no change of type for the way
    /// back to undo. Every one of those is a shape a subclass peer has never
    /// been built from, and this used to be a panic; the callers turn it into
    /// a refusal instead, so a route which reaches one arrives as a
    /// limitation rather than a crash.
    pub(crate) fn inverse(&self) -> Option<Self> {
        Some(match self {
            Self::Pointer { pointer, cpp, rust } => Self::Pointer {
                pointer: pointer.clone(),
                cpp: cpp.inverse()?,
                rust: rust.clone(),
            },
            Self::Whole { ty, cpp, rust } => Self::Whole {
                ty: ty.clone(),
                cpp: cpp.inverse()?,
                rust: rust.clone(),
            },
        })
    }

    pub(crate) const fn bridge_unsafe_needed(&self) -> bool {
        match self {
            Self::Pointer { rust, .. } => matches!(
                rust,
                PointerRustConversion::FromPlacementParamToNewReturn
                    | PointerRustConversion::FromPointerToReferenceWrapper
                    | PointerRustConversion::FromReferenceWrapperToPointer
            ),
            Self::Whole { rust, .. } => matches!(
                rust,
                WholeRustConversion::FromValueParamToPtr
                    | WholeRustConversion::FromRValueParamToPtr
            ),
        }
    }

    pub(crate) const fn is_placement_parameter(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                cpp: PointerCppConversion::IgnoredPlacementPtrParameter,
                ..
            }
        )
    }

    /// The class this conversion passes or returns by value, which C++
    /// destroys in the code making the call.
    pub(crate) fn value_held(&self) -> Option<&Type> {
        match self {
            Self::Whole {
                ty,
                cpp:
                    WholeCppConversion::FromReturnValueToPlacementPtr
                    | WholeCppConversion::FromValueToUniquePtr { .. }
                    | WholeCppConversion::FromPtrToValue
                    | WholeCppConversion::FromUniquePtrToValue,
                ..
            } => Some(ty),
            _ => None,
        }
    }

    pub(crate) const fn populate_return_value(&self) -> bool {
        !matches!(
            self,
            Self::Whole {
                cpp: WholeCppConversion::FromReturnValueToPlacementPtr,
                ..
            }
        )
    }

    /// Whether the local variable the Rust wrapper declares for this
    /// parameter has to be `mut`.
    pub(crate) fn requires_mutability(&self) -> Option<syn::token::Mut> {
        match self {
            Self::Pointer {
                rust: PointerRustConversion::FromPinMoveRefToPtr,
                ..
            } => Some(parse_quote! { mut }),
            _ => None,
        }
    }

    /// Whether this parameter reaches Rust as an `impl ValueParam<T>`, which
    /// borrows the caller's value for the duration of the call and so counts
    /// as a reference when working out lifetimes.
    pub(crate) const fn is_value_param(&self) -> bool {
        matches!(
            self,
            Self::Whole {
                rust: WholeRustConversion::FromValueParamToPtr,
                ..
            }
        )
    }

    /// Whether this parameter reaches Rust as one of the reference wrappers of
    /// `ReferencesWrappedAllFunctionsSafe`.
    pub(crate) const fn takes_reference_wrapper(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                rust: PointerRustConversion::FromReferenceWrapperToPointer,
                ..
            }
        )
    }

    /// Whether the C++ wrapper adds or removes a `volatile` qualifier, which
    /// a call from C++ into Rust has no way to undo.
    pub(crate) const fn casts_volatile(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                cpp: PointerCppConversion::FromVolatilePointerToPointer
                    | PointerCppConversion::FromVolatileReferenceToPointer
                    | PointerCppConversion::FromPointerToVolatilePointer
                    | PointerCppConversion::FromPointerToVolatileReference,
                ..
            }
        )
    }

    /// Whether this parameter is a Rust reference which the bridge receives
    /// as a raw pointer.
    pub(crate) const fn lends_reference_as_pointer(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                rust: PointerRustConversion::FromReferenceToPointer,
                ..
            }
        )
    }

    /// Whether this return value reaches Rust as one of those wrappers.
    pub(crate) const fn returns_reference_wrapper(&self) -> bool {
        matches!(
            self,
            Self::Pointer {
                rust: PointerRustConversion::FromPointerToReferenceWrapper,
                ..
            }
        )
    }
}

/// The `cxx::UniquePtr<T>` which stands in Rust for a `std::unique_ptr<T>`.
fn unique_ptr_of(innerty: &crate::minisyn::Type) -> Type {
    parse_quote! {
        cxx::UniquePtr < #innerty >
    }
}

/// A parameter or return type as C++ declared it, kept as the Rust type it was
/// converted to so that codegen spells it with the name map it emits names
/// with.
#[derive(Clone, Debug)]
pub enum DeclaredCppType {
    Plain(crate::minisyn::Type),
    /// Spelled by analysis already, every name qualified from the global
    /// namespace: a function pointer, whose C++ type comes from bindgen.
    Spelled(ClangSpelling),
    /// `T&&`, which converts to the pointer a `T&` does.
    RValueReference {
        pointee: crate::minisyn::Type,
        mutable: bool,
    },
}

/// A member function's type as C++ declares it, but for its class: return
/// type (`None` for `void`), parameter types, `const` and an `&`
/// ref-qualifier. Made only for a member every part of whose type has an
/// exact spelling; see `FnAnalysis::member_signature`. A free or static
/// function's has neither qualifier.
#[derive(Clone, Debug)]
pub struct MemberSignature {
    pub(crate) ret: Option<DeclaredCppType>,
    pub(crate) ret_qualifiers: ReturnQualifiers,
    pub(crate) params: Vec<DeclaredCppType>,
    pub(crate) is_const: bool,
    pub(crate) lvalue_ref_qualified: bool,
    /// The type as the analysis spells it, which tells two members apart.
    pub(crate) spelled: String,
}

/// The `const` and `volatile` C++ wrote on a return type itself, which are
/// part of the function's type.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReturnQualifiers {
    pub(crate) is_const: bool,
    pub(crate) is_volatile: bool,
}

impl ReturnQualifiers {
    /// The qualifiers as written after the return type, which qualifies a
    /// pointer itself rather than what it points to.
    pub(crate) const fn suffix(self) -> &'static str {
        match (self.is_const, self.is_volatile) {
            (true, true) => " const volatile",
            (true, false) => " const",
            (false, true) => " volatile",
            (false, false) => "",
        }
    }
}

/// How the method autocxx makes of a comparison operator C++ declares outside
/// a class calls it.
#[derive(Clone, Debug)]
pub enum NonMemberComparisonCall {
    /// Through a pointer of the declaration's own type to `ns::operator==` or
    /// the like, which selects exactly that declaration, its first parameter
    /// a reference to `class`. `signature` is filled in by the analysis of
    /// this function, from the types it converted, as the receiver and the
    /// argument of a member's; codegen refuses a body without one.
    Named {
        ns: Namespace,
        class: QualifiedName,
        signature: Option<Box<MemberSignature>>,
    },
    /// As the infix expression `receiver == arg`: a hidden friend, which only
    /// argument-dependent lookup finds, and which C++ declares no other
    /// function of its comparison to compete with.
    Infix,
    /// Not at all: the operator is withheld, for this reason.
    Withheld(NonMemberComparisonRefusal),
}

/// Why a comparison operator C++ declares outside a class is not bound as a
/// method of it.
#[derive(Clone, Copy, Debug)]
pub enum NonMemberComparisonRefusal {
    /// Its first parameter is the class by rvalue reference, which a
    /// method's receiver, a reference to an object which stays where it is,
    /// cannot be handed as.
    FirstOperandRValueReference,
    /// A hidden friend, which only `lhs == rhs` can call, beside another
    /// function of its comparison which that expression may find instead.
    Contested,
    /// A hidden friend declared in another class than its first operand's,
    /// which argument-dependent lookup on the operands need not search.
    FriendOfAnotherClass,
    /// A hidden friend of a class with a conversion function, beside which
    /// `lhs == rhs` considers the built-in comparisons of the converted value.
    FirstOperandConverts,
    /// `consteval`: called with constant arguments only, its address never
    /// taken outside a constant expression.
    Consteval,
}

/// How the method autocxx makes of an overloaded operator other than a
/// comparison calls it, where it does not call it as any other member.
#[derive(Clone, Debug)]
pub enum OperatorCall {
    /// Through a pointer of the declaration's own type to `ns::operator+` or
    /// the like, which selects exactly that declaration: a non-member a
    /// qualified name finds. `class` is the receiver's; `signature` is filled
    /// in by the analysis of this function as for
    /// [`NonMemberComparisonCall::Named`].
    Named {
        ns: Namespace,
        class: QualifiedName,
        signature: Option<Box<MemberSignature>>,
    },
    /// By qualified name with the `int` a postfix operator's last parameter
    /// is, `ns::operator++(receiver, 0)`: a pointer's type would name that
    /// parameter, which the binding does not take.
    Qualified(Namespace),
    /// As a call of the receiver's member with that `int`,
    /// `receiver.operator++(0)`, on the receiver cast to `base`, spelled as
    /// C++ spells it and with the cast's constness, for one a base declares:
    /// a postfix member.
    Member {
        base: Option<(ClangSpelling, ReceiverMutability)>,
    },
    /// As the operator expression, `receiver + arg`: a hidden friend, which
    /// only argument-dependent lookup finds, over operands no other
    /// declaration of the operator takes alike, which the expression's
    /// operands, of exactly the parameter types, therefore select.
    Infix,
    /// As a call of the operator by its unqualified name, `operator+(receiver,
    /// arg)`, and `operator++(receiver, 0)` for a postfix one: a hidden friend
    /// of a class template instantiation, which only argument-dependent lookup
    /// finds. A member of the operator takes no part in such a call, and the
    /// call is checked to return what the class template declares, so an
    /// explicit specialization declaring it with another return type fails to
    /// compile rather than having its result converted.
    NonMember,
    /// Not at all: the operator is withheld, for this reason.
    Withheld(OperatorWithheld),
}

/// Which operand of an overloaded operator a method's receiver stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorReceiver {
    /// The first: a member's object, or a non-member's first parameter,
    /// `lhs.operator_add(rhs)`.
    First,
    /// The second, the first not being a class autocxx binds:
    /// `rhs.operator_radd(lhs)`.
    Second,
    /// The second, the first being a standard stream: `value.write_to(out)`.
    Streamed,
}

/// Why a member function's type has no exact spelling.
#[derive(Clone, Debug)]
pub enum InexactSignature {
    NoReceiver,
    VolatileMember,
    RValueQualified,
    Variadic,
    ExplicitObject,
    QualifiedReturn,
    UnconvertedParameter,
    /// `return type` or `parameter N`.
    Unspellable(String),
    /// The name of a calling convention no member pointer can be declared
    /// with.
    MemberPointerConvention(String),
}

impl std::fmt::Display for InexactSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoReceiver => write!(f, "autocxx could not read its receiver"),
            Self::VolatileMember => write!(f, "it is a `volatile` member function"),
            Self::RValueQualified => write!(f, "it is `&&`-qualified"),
            Self::Variadic => write!(f, "it is variadic"),
            Self::ExplicitObject => write!(f, "it has an explicit object parameter"),
            Self::QualifiedReturn => write!(
                f,
                "its return type is itself `const` or `volatile` and a class or a function pointer, which autocxx does not write into a pointer's type"
            ),
            Self::UnconvertedParameter => write!(f, "autocxx could not convert a parameter"),
            Self::Unspellable(what) => {
                write!(f, "autocxx cannot write the C++ type of its {what} exactly")
            }
            Self::MemberPointerConvention(name) => write!(
                f,
                "no pointer to a member function may be declared with its calling convention, `{name}`"
            ),
        }
    }
}

/// A C++ variable with static storage duration, as an accessor's body names
/// it.
#[derive(Clone, Debug)]
pub enum CppVariable {
    /// A variable at namespace scope, by the name bindgen gave it, which is
    /// also its C++ name.
    Namespaced(QualifiedName),
    /// A static data member, by its class and its C++ name. bindgen's name for
    /// it joins the two, which names nothing in C++.
    Member { class: QualifiedName, name: String },
}

impl CppVariable {
    /// The variable as a diagnostic names it.
    pub fn to_cpp_name(&self) -> String {
        match self {
            Self::Namespaced(name) => name.to_cpp_name(),
            Self::Member { class, name } => class.as_cpp_name().member(name).written(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum CppFunctionBody {
    FunctionCall(Namespace, CppEffectiveName),
    /// A call through a pointer to function whose type is the callee's own
    /// signature, the way cxx calls a function it binds directly. The pointer's
    /// type selects the overload, so a set a call by name finds ambiguous,
    /// `f(int)` beside `f(const int&)`, is no obstacle.
    FunctionPointerCall(Namespace, CppEffectiveName),
    /// As [`CppFunctionBody::FunctionPointerCall`], through a pointer to member
    /// function called on the receiver, which keeps virtual dispatch. The
    /// class is the receiver's; its [`ReceiverMutability`] decides whether the
    /// pointer's type is `const`.
    MemberPointerCall {
        class: QualifiedName,
        method: CppEffectiveName,
        receiver_mutability: ReceiverMutability,
    },
    /// A call to a member the receiver's class inherits from a base, made on
    /// the receiver cast to that base so that nothing the receiver's own class
    /// declares can decide which member is called.
    ///
    /// The base is carried twice. Its C++ spelling is what the cast writes and
    /// is kept here because nothing else keeps it: garbage collection drops a
    /// base class nobody asked for, and the name map codegen would otherwise
    /// ask then falls back on bindgen's flattened identifier, which names
    /// nothing in C++. Its [`QualifiedName`] is what a directive naming the
    /// member on the base is matched against. That question is asked over
    /// every spelling the base answers to - a nested base answers to two -
    /// rather than over the one spelling the cast writes.
    ///
    /// The [`ReceiverMutability`] is the cast's, the receiver being a
    /// reference to `const` for a `const` member. `named_through`, as for
    /// [`Self::InheritedOverloadCall`], casts to the receiver's class instead,
    /// whose using-declaration brings in the base's members of the name and
    /// nothing else: lookup there finds the same set, `protected` members the
    /// declaration makes public included.
    BaseClassMethodCall {
        base: QualifiedName,
        base_cpp_spelling: ClangSpelling,
        method: CppEffectiveName,
        receiver_mutability: ReceiverMutability,
        named_through: Option<(QualifiedName, ClangSpelling)>,
    },
    /// A call of the receiver's conversion function to `target`, written
    /// `receiver.operator target()`. The conversion-function-id names the
    /// conversion functions to exactly that type, and the receiver, typed with
    /// the constness the declaration has, selects the declaration among them
    /// as the call any C++ caller writes would. A cast to the target would not
    /// do: it may pick a constructor of the target instead, and never calls a
    /// conversion function to the receiver's own class or to a base of it.
    ///
    /// `target` is the canonical type, written with every name qualified
    /// from the global namespace, so nothing the class declares can stand in
    /// for one; see `conversion_names::follows_operator`.
    ConversionFunctionCall {
        target: CppType,
    },
    /// A call of a comparison operator C++ declares outside the receiver's
    /// class, with the receiver as its first operand and the argument as its
    /// second. See [`NonMemberComparisonCall`]. `receiver_by_value` says the
    /// first operand is the class by value, which the call copies the
    /// receiver into.
    NonMemberComparison {
        operator: ComparisonOperator,
        call: NonMemberComparisonCall,
        receiver_by_value: bool,
    },
    /// A call of an overloaded operator other than a comparison which is
    /// not made as any other member's is: a non-member's, or a postfix
    /// member's, which passes the `int` the binding does not take. See
    /// [`OperatorCall`]. `receiver_by_value` says the operand the receiver
    /// stands for is the class by value, which the call copies the receiver
    /// into.
    OperatorCall {
        operator: OverloadedOperator,
        call: OperatorCall,
        receiver: OperatorReceiver,
        receiver_by_value: bool,
    },
    /// A call to one member of an overload set a base declares, inherited by
    /// the receiver's class: through a pointer to member whose type is that
    /// member's own as C++ declares it, applied to the receiver cast to the
    /// base. The pointer's type selects the member, so neither overload
    /// resolution nor default arguments take part; a pointer to a virtual
    /// member still dispatches virtually.
    ///
    /// The base is carried as for [`Self::BaseClassMethodCall`]. `signature`
    /// is filled in by the analysis of this function, from the types it
    /// converted; codegen refuses a body without one. `postfix` is as for
    /// [`Self::InstantiationMemberCall`]. `named_through` is the receiver's
    /// class and its C++ spelling where its using-declaration brings the
    /// member in: the address is then taken by naming the member there, where
    /// a `protected` member the declaration makes public may be named.
    InheritedOverloadCall {
        base: QualifiedName,
        base_cpp_spelling: ClangSpelling,
        method: CppEffectiveName,
        receiver_mutability: ReceiverMutability,
        signature: Option<Box<MemberSignature>>,
        postfix: bool,
        named_through: Option<(QualifiedName, ClangSpelling)>,
    },
    /// A call to a member function of a class template instantiation through
    /// a pointer to member, or to function for a static one, typed with the
    /// member as the class template declares it. A specialization which
    /// declares it otherwise - an explicit one, or one a constraint leaves
    /// with only a sibling of that name - then fails to compile rather than
    /// converting the value or calling the sibling. `signature` is filled in
    /// by the analysis of this function; codegen refuses a body without one.
    ///
    /// With `by_name`, a call by name leaving out arguments C++ has defaults
    /// for, where `signature` is the full member's: the pointer is still
    /// formed, and so is one from the name alone, which fails to compile
    /// where the instantiation declares anything else of that name.
    /// `postfix` says the member is a postfix operator, whose `int` the
    /// pointer's type has and the signature does not, and which is passed `0`.
    InstantiationMemberCall {
        class: QualifiedName,
        method: CppEffectiveName,
        is_static: bool,
        signature: Option<Box<MemberSignature>>,
        by_name: bool,
        postfix: bool,
    },
    /// A call to one of several members of the receiver's class which share a
    /// name, through a pointer to member whose type is that member's own as
    /// C++ declares it: neither overload resolution nor default arguments
    /// take part, and a virtual member still dispatches virtually.
    ExactMemberCall {
        class: QualifiedName,
        method: CppEffectiveName,
        signature: Box<MemberSignature>,
    },
    /// As [`Self::ExactMemberCall`], for a free function, or a static member
    /// of `class`, through a pointer to function.
    ExactFunctionCall {
        ns: Namespace,
        class: Option<QualifiedName>,
        function: CppEffectiveName,
        signature: Box<MemberSignature>,
    },
    /// Read a data member off the receiver, by the name C++ gives it. This is
    /// the whole body of a synthesized field accessor; see
    /// `analysis::field_accessors`.
    FieldRead(String),
    /// Assign the receiver's data member of this C++ name from the one
    /// parameter. The whole body of a synthesized field setter.
    FieldWrite(String),
    /// A call to an `operator=` of `class` through a pointer to member typed
    /// with its exact C++ signature, which selects that declaration among the
    /// class's others. `signature` is filled in by the analysis of this
    /// function; codegen refuses a body without one. See
    /// `analysis::assignment`.
    Assignment {
        class: QualifiedName,
        signature: Option<Box<MemberSignature>>,
    },
    /// Read a C++ variable with static storage duration. This is the whole
    /// body of the getter synthesized for one whose type Rust cannot be shown
    /// as bindgen declared it; see `analysis::statics`.
    VariableRead {
        name: CppVariable,
        /// Whether C++ may write the variable, so that nothing orders the
        /// read against a write on another thread and it is `unsafe`.
        unsynchronized: bool,
    },
    /// The body of the setter synthesized for a variable which C++ may write;
    /// see `analysis::statics`.
    VariableWrite(CppVariable),
    /// The address of the calling thread's object of a `thread_local`
    /// variable; see `analysis::statics`.
    VariableAddress(CppVariable),
    /// A function value type's `from_function_pointer`, whose argument, cast
    /// to the function pointer type, is what the `std::function` is built
    /// from.
    FunctionValueFromPointer,
    StaticMethodCall(Namespace, Ident, CppEffectiveName),
    PlacementNew(Namespace, Ident),
    /// [`Self::PlacementNew`], asserting with the message that C++ can build
    /// the type from the argument, and naming the constructor only where it
    /// can: see `construct_if_prelude`.
    PlacementNewIf(Namespace, Ident, String),
    ConstructSuperclass(QualifiedName),
    /// Call the receiver, a `std::function`, with the arguments.
    FunctionValueCall,
    /// Whether the receiver, a `std::function`, holds no target.
    FunctionValueIsEmpty,
    /// A copy of the receiver, a `std::function`.
    FunctionValueCopy,
    Cast,
    Destructor,
    AllocUninitialized(QualifiedName),
    FreeUninitialized(QualifiedName),
}

#[derive(Clone, Debug)]
pub enum CppFunctionKind {
    Function,
    Method,
    Constructor,
    ConstMethod,
    SynthesizedConstructor,
}

/// What the receiver is called in everything autocxx generates for a function
/// wrapper which is a method: the first parameter of the C++ function
/// `CppCodeGenerator` writes, and the first parameter of the `cxx::bridge`
/// declaration the function analysis writes for the same function.
///
/// Keeping the two the same is a convention, not a requirement: the C++ name
/// is local to the function `CppCodeGenerator` writes - its signature and its
/// body, nothing else reads it - the Rust name is local to the bridge
/// declaration, and C++ matches parameters by position, so the two can
/// diverge and everything still builds. It earns the constant anyway, because
/// a reader who meets `autocxx_gen_this` in a compiler diagnostic about the
/// generated C++ and then again in the bridge is looking at the same
/// parameter, and one constant is where to say so.
///
/// The name does have to be strange: cxx copies bridge parameter names into
/// the C++ shim it generates, so a C++ method with a parameter genuinely
/// called `autocxx_gen_this` produces a shim declaring that name twice, which
/// C++ rejects with "redefinition of parameter". Nothing detects or renames
/// around that collision today.
pub const RECEIVER_ARG_NAME: &str = "autocxx_gen_this";

/// The exception specification a generated C++ declaration carries.
///
/// Only the two forms autocxx ever writes: it reproduces a superclass virtual
/// method's promise not to throw, and writes nothing otherwise. It never
/// introduces a specification C++ did not declare, because `noexcept` on a
/// function which can throw turns a propagating exception into a call to
/// `std::terminate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CppExceptionSpecification {
    /// Write no specification.
    None,
    /// Write `noexcept`.
    Noexcept,
}

/// Whether, and how, a subclass peer's method passes its `obs` field - the
/// holder of the Rust object - first to the function it calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassObsField {
    No,
    /// As a reference, for the Rust trampoline of a subclass which is not
    /// `sync`.
    ByReference,
    /// As a pointer, for the Rust trampoline of a `sync` subclass: the call
    /// may destroy the peer, and the holder with it, which a reference
    /// argument would have to outlive.
    ByPointer,
}

#[derive(Clone, Debug)]
pub struct CppFunction {
    pub(crate) payload: CppFunctionBody,
    pub(crate) wrapper_function_name: crate::minisyn::Ident,
    /// Read only from the `CppFunction` a subclass method carries:
    /// `generate_subclass` names the superclass virtual method the peer class
    /// overrides from here, and the method its `_super` helper calls. The
    /// wrappers `analyze_foreign_fn` builds fill this in and nothing reads it.
    pub(crate) original_cpp_name: CppEffectiveName,
    pub(crate) return_conversion: Option<TypeConversionPolicy>,
    pub(crate) argument_conversion: Vec<TypeConversionPolicy>,
    pub(crate) kind: CppFunctionKind,
    pub(crate) pass_obs_field: PassObsField,
    pub(crate) qualification: Option<QualifiedName>,
    /// If this C++ function is overriding a ref-qualified virtual method, it
    /// must repeat the ref-qualifier, or it doesn't override anything and
    /// doesn't even compile alongside the method it's meant to override. That
    /// applies to `&&` just as much as to `&`: an override of a pure virtual
    /// `&&` method is generated and dispatches to Rust as usual, even though
    /// we generate no Rust binding for calling the superclass method.
    /// [`CppRefQualifier::None`] in every other case; autocxx never introduces
    /// a ref-qualifier which wasn't in the original C++.
    pub(crate) ref_qualifier: CppRefQualifier,
    /// Whether the body names a C++ declaration marked `[[deprecated]]`, so
    /// that the generated function is bracketed by a pragma which silences
    /// `-Wdeprecated-declarations` for it alone. The signal is not lost: the
    /// Rust binding carries `#[deprecated]` instead, where the caller who
    /// asked for the function is the one who hears about it. See
    /// google/autocxx#1403.
    pub(crate) calls_deprecated: bool,
    /// Whether the body names something with internal linkage, so that the
    /// wrapper is `static` too: every file including the generated header
    /// gets a wrapper calling its own copy, where an `inline` one would be a
    /// single definition naming a different entity in each.
    pub(crate) internal_linkage: bool,
    /// Whether this is a subclass peer's override of a superclass virtual
    /// method, and so is declared `override`.
    ///
    /// Every part of the signature is worked out from conversions rather than
    /// copied from the superclass, so a mistake in any of them yields a
    /// well-formed method which simply overrides nothing - it compiles, it is
    /// never called, and the superclass's own implementation runs instead.
    /// `override` turns that silence into a compile error. It goes only on the
    /// in-class declaration; C++ forbids it on an out-of-line definition.
    ///
    /// False for the peer's `_super` helper, which is a new method of its own
    /// rather than an override, and for every function outside a peer class.
    pub(crate) is_virtual_override: bool,
    /// The exception specification this declaration repeats. Only ever
    /// [`CppExceptionSpecification::Noexcept`] for a subclass peer's override
    /// of a superclass virtual method which itself promises not to throw:
    /// C++ rejects an override whose specification is looser than that of the
    /// method it overrides. Nothing else autocxx generates overrides anything,
    /// so nothing else is constrained.
    pub(crate) exception_specification: CppExceptionSpecification,
    /// Whether the body runs inside handlers which pass a `std::exception` on
    /// and replace anything else with a `std::runtime_error`, for a function
    /// designated by `throws!`. cxx turns only a `std::exception` into an
    /// `Err`; anything else would meet its `noexcept` shim and terminate.
    pub(crate) catches_exceptions: bool,
    /// The type the call this wraps returns, where it is a specialization
    /// autocxx names by all of its template arguments, other than a map's, by
    /// value, by reference or through a pointer: the wrapper's own return
    /// would convert another type to it without a word, so the C++ build
    /// checks the call. One by value is also checked to be destructible,
    /// since the `std::unique_ptr` it arrives in destroys it.
    pub(crate) returned_instantiation: Option<DeclaredType>,
    /// The calling convention of the function the body calls, which a pointer
    /// it takes to the function must be declared with; for a subclass peer's
    /// override, that of the function it overrides, which it repeats.
    pub(crate) calling_convention: CallingConvention,
}

/// Every combination of conversions which the rest of autocxx builds, and what
/// each variant of [`TypeConversionPolicy`] answers about it.
///
/// The combinations here are the ones the analysis can produce, gathered by
/// reading every construction site and confirmed by instrumenting them and
/// generating code for a battery of headers covering methods, constructors,
/// placement new, references and mutable references, rvalue parameters and
/// rvalue returns, subclasses, POD and non-POD types, strings and containers,
/// under both unsafety policies and with and without forced wrapper
/// generation.
///
/// What is *not* here is the point of the enum: there is no way to write a
/// conversion which reads a pointee alongside a type which is not a pointer.
/// [`PointerCppConversion`] and [`PointerRustConversion`] exist only inside
/// [`TypeConversionPolicy::Pointer`], which holds the [`BridgePointer`] they
/// read; [`WholeCppConversion`] and [`WholeRustConversion`] exist only inside
/// [`TypeConversionPolicy::Whole`], which holds no pointer and contains no
/// conversion which wants one. Each conversion appears in exactly one of the
/// two families, but for the identity, which means nothing at all in either.
/// A test cannot demonstrate the absence, because the code which would
/// demonstrate it does not compile.
#[cfg(test)]
mod tests {
    use super::*;
    use quote::ToTokens;

    fn ty(tokens: &str) -> Type {
        syn::parse_str(tokens).unwrap()
    }

    fn spelt(ty: &Type) -> String {
        ty.to_token_stream().to_string()
    }

    /// The pointer conversions, paired as the analysis pairs them.
    fn pointer_policies() -> Vec<TypeConversionPolicy> {
        let ptr_mut = BridgePointer::to(ty("Bob"), true);
        let ptr_const = BridgePointer::to(ty("Bob"), false);
        vec![
            // A raw pointer parameter, handed straight over.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::None,
                PointerRustConversion::None,
            ),
            // A destructor's receiver.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::None,
                PointerRustConversion::FromTypeToPtr,
            ),
            // A constructor's receiver.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::None,
                PointerRustConversion::FromPinMaybeUninitToPtr,
            ),
            // A move constructor's source.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::FromPtrToMove,
                PointerRustConversion::FromPinMoveRefToPtr,
            ),
            // The destination a placement-new return is constructed into.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::IgnoredPlacementPtrParameter,
                PointerRustConversion::FromPlacementParamToNewReturn,
            ),
            // A wrapped reference parameter, and its inverse for a subclass.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::FromPointerToReference,
                PointerRustConversion::FromReferenceWrapperToPointer,
            ),
            TypeConversionPolicy::pointer(
                ptr_const.clone(),
                PointerCppConversion::FromReferenceToPointer,
                PointerRustConversion::FromReferenceWrapperToPointer,
            ),
            // A wrapped reference return, and its inverse.
            TypeConversionPolicy::pointer(
                ptr_const.clone(),
                PointerCppConversion::FromReferenceToPointer,
                PointerRustConversion::FromPointerToReferenceWrapper,
            ),
            TypeConversionPolicy::pointer(
                ptr_const,
                PointerCppConversion::FromPointerToReference,
                PointerRustConversion::FromPointerToReferenceWrapper,
            ),
            // An rvalue reference return, wrapped and not, and their inverses.
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::FromRValueReferenceToPointer,
                PointerRustConversion::None,
            ),
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::FromRValueReferenceToPointer,
                PointerRustConversion::FromPointerToReferenceWrapper,
            ),
            TypeConversionPolicy::pointer(
                ptr_mut.clone(),
                PointerCppConversion::FromPointerToRValueReference,
                PointerRustConversion::None,
            ),
            TypeConversionPolicy::pointer(
                ptr_mut,
                PointerCppConversion::FromPointerToRValueReference,
                PointerRustConversion::FromPointerToReferenceWrapper,
            ),
        ]
    }

    /// The conversions of a type handed on whole, paired as the analysis pairs
    /// them.
    fn whole_policies() -> Vec<TypeConversionPolicy> {
        let subclass = SubclassName::from_holder_name(&crate::types::make_ident("BobHolder"));
        vec![
            TypeConversionPolicy::new_unconverted(ty("Bob")),
            // A subclass holder.
            TypeConversionPolicy::whole(
                ty("rust::Box<BobHolder>"),
                WholeCppConversion::Move,
                WholeRustConversion::ToBoxedUpHolder(subclass, false),
            ),
            // A POD-safe type with no copy constructor, by value.
            TypeConversionPolicy::whole(
                ty("Bob"),
                WholeCppConversion::Move,
                WholeRustConversion::None,
            ),
            // A subclass's view of a smart pointer by rvalue reference.
            TypeConversionPolicy::whole(
                ty("&mut UniquePtr<Bob>"),
                WholeCppConversion::RValueReferenceThroughReference { is_const: false },
                WholeRustConversion::None,
            ),
            // A POD out of the user's own headers, by value.
            TypeConversionPolicy::whole(
                ty("Bob"),
                WholeCppConversion::MoveOrCopy,
                WholeRustConversion::None,
            ),
            // A std::string parameter, which Rust may hand over as a &str.
            TypeConversionPolicy::whole(
                ty("CxxString"),
                WholeCppConversion::FromUniquePtrToValue,
                WholeRustConversion::FromStr,
            ),
            // The same for a subclass, which takes the simpler route.
            TypeConversionPolicy::whole(
                ty("CxxString"),
                WholeCppConversion::FromUniquePtrToValue,
                WholeRustConversion::None,
            ),
            // A non-POD parameter by value, and an rvalue-reference one.
            TypeConversionPolicy::whole(
                ty("Bob"),
                WholeCppConversion::FromPtrToValue,
                WholeRustConversion::FromValueParamToPtr,
            ),
            TypeConversionPolicy::whole(
                ty("Bob"),
                WholeCppConversion::FromPtrToRValueReference { is_const: false },
                WholeRustConversion::FromRValueParamToPtr,
            ),
            // A non-POD return, and the inverses of the two above.
            TypeConversionPolicy::new_to_unique_ptr(ty("Bob")),
            TypeConversionPolicy::whole(
                ty("CxxString"),
                WholeCppConversion::FromValueToUniquePtr { direct_new: false },
                WholeRustConversion::FromStr,
            ),
            // A return which is emplaced into a caller's pointer instead.
            TypeConversionPolicy::new_for_placement_return(ty("Bob")),
            // A std::string_view parameter, built in C++ over bytes Rust lends.
            TypeConversionPolicy::whole(
                ty("autocxx::CppStringView"),
                WholeCppConversion::FromRustBytesToStringView {
                    by_reference: false,
                },
                WholeRustConversion::FromBytes,
            ),
        ]
    }

    /// The bridge type comes back out spelt as the bridge would spell it,
    /// whichever variant holds it. For a pointer that means rebuilding it from
    /// the pointee and the mutability, which is where the old free-floating
    /// `syn::Type` used to be read back.
    #[test]
    fn every_policy_names_its_bridge_type() {
        for policy in pointer_policies() {
            let spelling = spelt(&policy.cxxbridge_type());
            assert!(
                spelling == "* mut Bob" || spelling == "* const Bob",
                "{spelling}"
            );
        }
        for policy in whole_policies() {
            assert_ne!(spelt(&policy.cxxbridge_type()), "");
        }
    }

    /// What each conversion inverts to, in full. Three of them lose
    /// information on the way - a `MoveOrCopy` and a `FromPtrToValue` both
    /// invert to something whose own inverse is a third thing - so this is a
    /// table rather than a round trip, and the table is what a subclass peer's
    /// C++ signature is built from.
    #[test]
    fn every_conversion_inverts_to_the_expected_one() {
        let inverses: Vec<String> = pointer_policies()
            .into_iter()
            .chain(whole_policies())
            .map(|policy| match policy.inverse() {
                Some(TypeConversionPolicy::Pointer { cpp, .. }) => format!("{cpp:?}"),
                Some(TypeConversionPolicy::Whole { cpp, .. }) => format!("{cpp:?}"),
                None => "-".to_string(),
            })
            .collect();
        assert_eq!(
            inverses,
            vec![
                // The pointer conversions, in the order they are built above.
                "None",
                "None",
                "None",
                "-",
                "-",
                "FromReferenceToPointer",
                "FromPointerToReference",
                "FromPointerToReference",
                "FromReferenceToPointer",
                "FromPointerToRValueReference",
                "FromPointerToRValueReference",
                "FromRValueReferenceToPointer",
                "FromRValueReferenceToPointer",
                // Then the conversions of a type handed on whole.
                "None",
                "Move",
                "Move",
                "ReferenceFromRValueReference { is_const: false }",
                "None",
                "FromValueToUniquePtr { direct_new: false }",
                "FromValueToUniquePtr { direct_new: false }",
                "FromValueToUniquePtr { direct_new: false }",
                "FromValueToUniquePtr { direct_new: false }",
                "FromUniquePtrToValue",
                "FromUniquePtrToValue",
                "-",
                // The string_view parameter, whose opposite would hand Rust a
                // borrow of C++'s characters for as long as it liked.
                "-",
            ]
        );
    }

    /// Inverting a conversion leaves the bridge type and the Rust side of the
    /// conversion alone: only what C++ does with the value has an opposite.
    #[test]
    fn inversion_changes_only_the_cpp_side() {
        for policy in pointer_policies().into_iter().chain(whole_policies()) {
            let Some(inverted) = policy.inverse() else {
                continue;
            };
            assert_eq!(
                spelt(&policy.cxxbridge_type()),
                spelt(&inverted.cxxbridge_type())
            );
            assert_eq!(policy.rust_work_needed(), inverted.rust_work_needed());
        }
    }

    /// The conversions with no opposite, named. A subclass peer built from one
    /// of these is what the callers of `inverse` refuse.
    #[test]
    fn the_conversions_without_an_opposite_are_the_expected_ones() {
        let without: Vec<String> = pointer_policies()
            .into_iter()
            .chain(whole_policies())
            .filter(|policy| policy.inverse().is_none())
            .map(|policy| match policy {
                TypeConversionPolicy::Pointer { cpp, .. } => format!("{cpp:?}"),
                TypeConversionPolicy::Whole { cpp, .. } => format!("{cpp:?}"),
            })
            .collect();
        assert_eq!(
            without,
            vec![
                "FromPtrToMove",
                "IgnoredPlacementPtrParameter",
                "FromReturnValueToPlacementPtr",
                "FromRustBytesToStringView { by_reference: false }",
            ]
        );
    }

    /// A pointer is read back as the two halves it was built from, and
    /// anything which is not one is turned away rather than mistaken for one.
    #[test]
    fn a_bridge_pointer_is_only_ever_a_pointer() {
        let pointer = BridgePointer::from_type(&ty("*const Bob")).expect("that is a pointer");
        assert_eq!(spelt(pointer.pointee()), "Bob");
        assert!(!pointer.is_mut());
        assert_eq!(spelt(&pointer.ty()), "* const Bob");
        let pointer = BridgePointer::from_type(&ty("*mut Bob")).expect("that is a pointer");
        assert!(pointer.is_mut());
        assert_eq!(spelt(&pointer.ty()), "* mut Bob");
        assert!(BridgePointer::from_type(&ty("Bob")).is_none());
        assert!(BridgePointer::from_type(&ty("&Bob")).is_none());
    }

    /// The three shapes a returned C++ reference reaches the conversion in all
    /// name the same pointer, and a fourth shape is refused with a reason.
    #[test]
    fn a_returned_reference_is_read_in_each_shape_it_arrives_in() {
        for (arrives_as, expected) in [
            ("*mut Bob", "* mut Bob"),
            ("&Bob", "* const Bob"),
            ("&mut Bob", "* mut Bob"),
            ("std::pin::Pin<&mut Bob>", "* mut Bob"),
        ] {
            let pointer = reference_return_as_pointer(&ty(arrives_as)).expect(arrives_as);
            assert_eq!(spelt(&pointer.ty()), expected, "{arrives_as}");
        }
        assert!(matches!(
            reference_return_as_pointer(&ty("Bob")),
            Err(ConvertErrorFromCpp::UnexpectedReferenceReturn(_))
        ));
    }

    /// A forced conversion which needs a pointer is refused where the type
    /// converter produced none, rather than travelling on to crash in codegen.
    #[test]
    fn a_forced_pointer_conversion_needs_a_pointer() {
        assert!(matches!(
            ForcedRustConversion::Identity.on_whole(&ty("Bob")),
            Ok(WholeRustConversion::None)
        ));
        assert!(matches!(
            ForcedRustConversion::Pointer(PointerRustConversion::FromTypeToPtr)
                .on_whole(&ty("Bob")),
            Err(ConvertErrorFromCpp::ParameterWasNotAPointer(_))
        ));
    }
}
