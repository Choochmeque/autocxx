// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What a `const` or `volatile` makes of each position a type can be in.
//!
//! One table, [`decide`]: a position and the qualifiers C++ wrote there give
//! the form the binding takes or the reason it is refused. Each site which
//! meets a qualifier asks it; what the site then generates, and the text of
//! a refusal, stay with the site.
//!
//! Two kinds of read are not bindings and stay out: how C++ itself declares
//! a class's special members, which `implicit_constructors.rs` follows, and
//! how a declaration is spelled or told from its overloads.
//!
//! A parameter taken by value has no row. C++ leaves a qualifier on the
//! parameter itself out of the function's type, and the callee's copy is its
//! own, so the binding is the one the unqualified parameter gets.

use super::cv_type::Cv;

/// Where in a declaration a qualified type is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CvPosition {
    /// A value returned.
    ReturnValue,
    /// A container specialization returned by value, which Rust receives in
    /// a `UniquePtr` moved out of the result.
    ReturnedSpecialization,
    /// What a parameter points or refers to, through a pointer or an lvalue
    /// reference.
    ParamPointee,
    /// What a parameter's rvalue reference refers to, where an overload
    /// taking an unqualified `T&&` could be called in its place.
    ParamRvalueReferent,
    /// What an rvalue reference refers to where it is read as the source of a
    /// move: a move constructor's, or one analysed again for such a call.
    MoveSource,
    /// What a returned pointer or lvalue reference points or refers to.
    ReturnPointee,
    /// What a returned rvalue reference refers to.
    ReturnRvalueReferent,
    /// Beneath a signature's pointee, as in `volatile T**`; `mutable_above`
    /// where a level above it is not `const`.
    BuriedPointee { mutable_above: bool },
    /// Beneath a returned pointee.
    ReturnBuriedPointee,
    /// Beneath a pointee in a data member or a typedef's target, which is no
    /// signature.
    DataBuriedPointee,
    /// The object a member function is called on.
    Receiver,
    /// A data member of a class Rust holds opaquely, reached through its
    /// accessors.
    DataMember,
    /// A data member of a class Rust holds by value.
    PodMember,
    /// A bitfield of a class Rust holds by value.
    PodBitfield,
    /// A variable at namespace scope, or a class's static data member.
    Variable,
    /// A template argument.
    TemplateArgument(Template),
    /// The element of an array.
    ArrayElement,
    /// A closure's parameter or return which is no pointer: by value or by
    /// reference.
    ClosureValue,
    /// What a closure's pointer parameter or return points to. A function
    /// pointer's signature is `function_pointer`; a `std::function`'s is not.
    ClosurePointee { function_pointer: bool },
    /// Beneath a closure's pointee.
    ClosureBuriedPointee,
    /// The element an `iterable!` range hands out.
    IterableElement,
}

/// Which kind of template an argument is given to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    /// `std::unique_ptr` or `std::shared_ptr`.
    SmartPointer,
    /// Any other template cxx spells generically: `std::vector`, `rust::Box`.
    CxxContainer,
    /// A template of the user's, named by a concrete type.
    User,
    /// A `std::map`'s or `std::unordered_map`'s mapped type.
    MapMapped,
}

/// What a qualified level is, where that changes the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// A built-in type a `volatile` read can copy on either side.
    Scalar,
    /// An enumeration.
    Enum,
    /// A pointer.
    Pointer,
    /// A class.
    Class,
    /// Anything else, or a level whose position answers alike for every
    /// kind.
    Any,
}

/// The qualifiers on a level and what that level is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CvShape {
    pub cv: Cv,
    pub object: Object,
}

impl CvShape {
    pub const fn new(is_const: bool, is_volatile: bool, object: Object) -> Self {
        Self {
            cv: Cv {
                is_const,
                is_volatile,
                is_restrict: false,
                address_space: None,
            },
            object,
        }
    }

    /// A `volatile`, and no `const`.
    pub const fn volatile(object: Object) -> Self {
        Self::new(false, true, object)
    }
}

/// How a qualified position is bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RustForm {
    /// No qualifier to answer for.
    Plain,
    /// Called through a wrapper returning the unqualified type, which a
    /// `volatile` value is read into.
    ReturnedByWrapper,
    /// An `autocxx::VolatilePtr` or `autocxx::VolatileConstPtr`, whose
    /// accesses are volatile.
    VolatileHandle,
    /// The address Rust lends, which the wrapper casts the qualifier back
    /// onto before the call.
    QualifierCastOn,
    /// Handed on as a move's source, as the rest of the analysis does for one.
    Forwarded,
    /// Declared without the qualifier, which C++ adds back implicitly because
    /// every level above it is `const`.
    QualifiedByCpp,
    /// Kept in the Rust type as it stands, `*const T` or `&T`, or as data.
    Native,
    /// A `const` member function, called on `&self`.
    SharedReceiver,
    /// Read, never written: a getter with no setter, or an immutable static.
    ReadOnly,
    /// Accessed in C++ by its accessors; `const` withholds the setter.
    AccessedInCpp,
    /// The opaque holder autocxx makes for the instantiation.
    Holder,
    /// The concrete type for the instantiation, spelled with the qualifier.
    Spelled,
    /// The array is as `const` as its element.
    QualifiesArray,
}

/// Why a qualified position is refused. Each names the refusal its site
/// raises; the text is the site's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CvRefusal {
    VolatileReturn,
    VolatileIndirectReturn,
    VolatileRValueReference,
    BuriedVolatile,
    VolatileMemberFunction,
    VolatileMember,
    PodVolatileMember,
    PodVolatileBitfield,
    VolatileVariable,
    VolatileTemplateArgument,
    ConstCxxContainerPayload,
    SpecializationByConstValue,
    QualifiedMappedType,
    VolatileInClosure,
    IterableElementVolatile,
}

/// What [`decide`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Bind(RustForm),
    Refuse(CvRefusal),
}

/// `refusal` where `refused`, else `form`.
const fn refused_if(refused: bool, refusal: CvRefusal, form: RustForm) -> Decision {
    if refused {
        Decision::Refuse(refusal)
    } else {
        Decision::Bind(form)
    }
}

/// The binding `shape` gets at `position`.
///
/// `volatile` decides wherever it is written, being the qualifier Rust has no
/// type for; `const` answers only where there is no `volatile`, but for an
/// array, which is as `const` as its element whatever else it is, and a
/// returned specialization, which cannot be moved out of a `const` one.
#[must_use]
pub const fn decide(position: CvPosition, shape: CvShape) -> Decision {
    use CvRefusal as R;
    use Decision::{Bind, Refuse};
    use RustForm as F;
    let Cv {
        is_const,
        is_volatile,
        is_restrict: _,
        address_space: _,
    } = shape.cv;
    if !is_const && !is_volatile {
        return Bind(F::Plain);
    }
    let scalar = matches!(shape.object, Object::Scalar);
    let copied_by_cpp = matches!(
        shape.object,
        Object::Scalar | Object::Enum | Object::Pointer
    );
    match position {
        CvPosition::ReturnValue => refused_if(
            is_volatile && !copied_by_cpp,
            R::VolatileReturn,
            F::ReturnedByWrapper,
        ),
        CvPosition::ReturnedSpecialization => {
            if is_const {
                Refuse(R::SpecializationByConstValue)
            } else {
                decide(CvPosition::ReturnValue, shape)
            }
        }
        CvPosition::ParamPointee => match (is_volatile, scalar) {
            (false, _) => Bind(F::Native),
            (true, true) => Bind(F::VolatileHandle),
            (true, false) => Bind(F::QualifierCastOn),
        },
        CvPosition::ParamRvalueReferent => {
            refused_if(is_volatile, R::VolatileRValueReference, F::Native)
        }
        CvPosition::MoveSource => match (is_volatile, scalar) {
            (false, _) => Bind(F::Native),
            (true, true) => Refuse(R::VolatileRValueReference),
            (true, false) => Bind(F::Forwarded),
        },
        CvPosition::ReturnPointee => match (is_volatile, scalar) {
            (false, _) => Bind(F::Native),
            (true, true) => Bind(F::VolatileHandle),
            (true, false) => Refuse(R::VolatileIndirectReturn),
        },
        CvPosition::ReturnRvalueReferent => match (is_volatile, scalar) {
            (false, _) => Bind(F::Native),
            (true, true) => Refuse(R::VolatileRValueReference),
            (true, false) => Refuse(R::VolatileIndirectReturn),
        },
        CvPosition::BuriedPointee { mutable_above } => match (is_volatile, mutable_above) {
            (false, _) => Bind(F::Native),
            (true, true) => Refuse(R::BuriedVolatile),
            (true, false) => Bind(F::QualifiedByCpp),
        },
        CvPosition::ReturnBuriedPointee => refused_if(is_volatile, R::BuriedVolatile, F::Native),
        CvPosition::DataBuriedPointee => Bind(F::Native),
        CvPosition::Receiver => {
            refused_if(is_volatile, R::VolatileMemberFunction, F::SharedReceiver)
        }
        CvPosition::DataMember => match (is_volatile, copied_by_cpp) {
            (false, _) => Bind(F::ReadOnly),
            (true, true) => Bind(F::AccessedInCpp),
            (true, false) => Refuse(R::VolatileMember),
        },
        CvPosition::PodMember => refused_if(is_volatile, R::PodVolatileMember, F::Native),
        CvPosition::PodBitfield => refused_if(is_volatile, R::PodVolatileBitfield, F::Native),
        CvPosition::Variable => refused_if(is_volatile, R::VolatileVariable, F::ReadOnly),
        CvPosition::TemplateArgument(template) => match (is_volatile, template) {
            (true, Template::SmartPointer | Template::CxxContainer | Template::User) => {
                Refuse(R::VolatileTemplateArgument)
            }
            (_, Template::MapMapped) => Refuse(R::QualifiedMappedType),
            (false, Template::SmartPointer) => Bind(F::Holder),
            (false, Template::CxxContainer) => Refuse(R::ConstCxxContainerPayload),
            (false, Template::User) => Bind(F::Spelled),
        },
        CvPosition::ArrayElement => Bind(if is_const {
            F::QualifiesArray
        } else {
            F::Native
        }),
        CvPosition::ClosureValue | CvPosition::ClosureBuriedPointee => {
            refused_if(is_volatile, R::VolatileInClosure, F::Native)
        }
        CvPosition::ClosurePointee { function_pointer } => {
            let carried = function_pointer && matches!(shape.object, Object::Enum | Object::Class);
            refused_if(is_volatile && !carried, R::VolatileInClosure, F::Native)
        }
        CvPosition::IterableElement => {
            refused_if(is_volatile, R::IterableElementVolatile, F::Native)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decide, CvPosition, CvRefusal, CvShape, Decision, Object, RustForm, Template};
    use CvRefusal as R;
    use Decision::{Bind, Refuse};
    use RustForm as F;

    const OBJECTS: [Object; 5] = [
        Object::Scalar,
        Object::Enum,
        Object::Pointer,
        Object::Class,
        Object::Any,
    ];

    /// Every cell of `position`, in the order `plain`, `const`, then
    /// `volatile` and `const volatile` for each of [`OBJECTS`], is the one
    /// given.
    fn assert_row(
        position: CvPosition,
        plain: Decision,
        constant: Decision,
        volatile: [Decision; 5],
        const_volatile: [Decision; 5],
    ) {
        for object in OBJECTS {
            assert_eq!(
                decide(position, CvShape::new(false, false, object)),
                plain,
                "{position:?} unqualified {object:?}"
            );
            assert_eq!(
                decide(position, CvShape::new(true, false, object)),
                constant,
                "{position:?} const {object:?}"
            );
        }
        for (object, (v, cv)) in OBJECTS
            .into_iter()
            .zip(volatile.into_iter().zip(const_volatile))
        {
            assert_eq!(
                decide(position, CvShape::volatile(object)),
                v,
                "{position:?} volatile {object:?}"
            );
            assert_eq!(
                decide(position, CvShape::new(true, true, object)),
                cv,
                "{position:?} const volatile {object:?}"
            );
        }
    }

    /// The row of a position where `volatile` decides alike for every object.
    fn assert_flat_row(position: CvPosition, constant: Decision, volatile: Decision) {
        assert_row(
            position,
            Bind(F::Plain),
            constant,
            [volatile; 5],
            [volatile; 5],
        );
    }

    #[test]
    fn a_returned_value_is_unqualified_by_a_wrapper_unless_it_is_a_volatile_class() {
        let w = Bind(F::ReturnedByWrapper);
        let r = Refuse(R::VolatileReturn);
        let row = [w, w, w, r, r];
        assert_row(CvPosition::ReturnValue, Bind(F::Plain), w, row, row);
    }

    #[test]
    fn a_const_returned_specialization_is_refused() {
        let w = Bind(F::ReturnedByWrapper);
        let c = Refuse(R::SpecializationByConstValue);
        let r = Refuse(R::VolatileReturn);
        assert_row(
            CvPosition::ReturnedSpecialization,
            Bind(F::Plain),
            c,
            [w, w, w, r, r],
            [c; 5],
        );
    }

    #[test]
    fn a_parameter_pointee_is_a_handle_for_a_scalar_and_cast_back_on_otherwise() {
        let c = Bind(F::QualifierCastOn);
        let row = [Bind(F::VolatileHandle), c, c, c, c];
        assert_row(
            CvPosition::ParamPointee,
            Bind(F::Plain),
            Bind(F::Native),
            row,
            row,
        );
    }

    #[test]
    fn a_volatile_parameter_rvalue_referent_is_refused() {
        assert_flat_row(
            CvPosition::ParamRvalueReferent,
            Bind(F::Native),
            Refuse(R::VolatileRValueReference),
        );
    }

    #[test]
    fn a_volatile_move_source_is_forwarded_unless_it_is_a_scalar() {
        let f = Bind(F::Forwarded);
        let row = [Refuse(R::VolatileRValueReference), f, f, f, f];
        assert_row(
            CvPosition::MoveSource,
            Bind(F::Plain),
            Bind(F::Native),
            row,
            row,
        );
    }

    #[test]
    fn a_returned_pointee_is_a_handle_for_a_scalar_and_refused_otherwise() {
        let r = Refuse(R::VolatileIndirectReturn);
        let row = [Bind(F::VolatileHandle), r, r, r, r];
        assert_row(
            CvPosition::ReturnPointee,
            Bind(F::Plain),
            Bind(F::Native),
            row,
            row,
        );
    }

    #[test]
    fn a_volatile_returned_rvalue_referent_is_refused() {
        let r = Refuse(R::VolatileIndirectReturn);
        let row = [Refuse(R::VolatileRValueReference), r, r, r, r];
        assert_row(
            CvPosition::ReturnRvalueReferent,
            Bind(F::Plain),
            Bind(F::Native),
            row,
            row,
        );
    }

    #[test]
    fn a_buried_volatile_is_added_back_by_cpp_only_beneath_const_levels() {
        assert_flat_row(
            CvPosition::BuriedPointee {
                mutable_above: false,
            },
            Bind(F::Native),
            Bind(F::QualifiedByCpp),
        );
        assert_flat_row(
            CvPosition::BuriedPointee {
                mutable_above: true,
            },
            Bind(F::Native),
            Refuse(R::BuriedVolatile),
        );
        assert_flat_row(
            CvPosition::ReturnBuriedPointee,
            Bind(F::Native),
            Refuse(R::BuriedVolatile),
        );
        assert_flat_row(
            CvPosition::DataBuriedPointee,
            Bind(F::Native),
            Bind(F::Native),
        );
    }

    #[test]
    fn a_const_receiver_is_shared_and_a_volatile_one_refused() {
        assert_flat_row(
            CvPosition::Receiver,
            Bind(F::SharedReceiver),
            Refuse(R::VolatileMemberFunction),
        );
    }

    #[test]
    fn a_volatile_data_member_is_accessed_in_cpp_unless_it_is_a_class() {
        let a = Bind(F::AccessedInCpp);
        let m = Refuse(R::VolatileMember);
        let row = [a, a, a, m, m];
        assert_row(
            CvPosition::DataMember,
            Bind(F::Plain),
            Bind(F::ReadOnly),
            row,
            row,
        );
    }

    #[test]
    fn a_volatile_member_of_a_class_held_by_value_is_refused() {
        assert_flat_row(
            CvPosition::PodMember,
            Bind(F::Native),
            Refuse(R::PodVolatileMember),
        );
        assert_flat_row(
            CvPosition::PodBitfield,
            Bind(F::Native),
            Refuse(R::PodVolatileBitfield),
        );
    }

    #[test]
    fn a_const_variable_is_read_only_and_a_volatile_one_refused() {
        assert_flat_row(
            CvPosition::Variable,
            Bind(F::ReadOnly),
            Refuse(R::VolatileVariable),
        );
    }

    #[test]
    fn a_template_argument_keeps_const_only_where_its_template_can() {
        let volatile = Refuse(R::VolatileTemplateArgument);
        let position = CvPosition::TemplateArgument;
        assert_flat_row(position(Template::SmartPointer), Bind(F::Holder), volatile);
        assert_flat_row(
            position(Template::CxxContainer),
            Refuse(R::ConstCxxContainerPayload),
            volatile,
        );
        assert_flat_row(position(Template::User), Bind(F::Spelled), volatile);
        let mapped = Refuse(R::QualifiedMappedType);
        assert_flat_row(position(Template::MapMapped), mapped, mapped);
    }

    #[test]
    fn an_array_is_as_const_as_its_element() {
        let n = Bind(F::Native);
        let q = Bind(F::QualifiesArray);
        assert_row(CvPosition::ArrayElement, Bind(F::Plain), q, [n; 5], [q; 5]);
    }

    #[test]
    fn a_closure_carries_volatile_only_on_a_function_pointers_class_or_enum_pointee() {
        let r = Refuse(R::VolatileInClosure);
        let n = Bind(F::Native);
        assert_flat_row(CvPosition::ClosureValue, n, r);
        assert_flat_row(CvPosition::ClosureBuriedPointee, n, r);
        assert_flat_row(
            CvPosition::ClosurePointee {
                function_pointer: false,
            },
            n,
            r,
        );
        let row = [r, n, r, n, r];
        assert_row(
            CvPosition::ClosurePointee {
                function_pointer: true,
            },
            Bind(F::Plain),
            n,
            row,
            row,
        );
    }

    #[test]
    fn a_volatile_iterable_element_is_refused() {
        assert_flat_row(
            CvPosition::IterableElement,
            Bind(F::Native),
            Refuse(R::IterableElementVolatile),
        );
    }
}
