// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The C++ operators bindgen generates functions for under names of its own,
//! and the names autocxx binds each under in Rust.

use std::fmt::{self, Display};

use crate::parse_callbacks::comparison_operator_cpp_name;
use crate::vendored_bindgen::callbacks::{ComparisonOperator, OverloadedOperator};

/// An operator bindgen generated a function for under a reserved name: a
/// comparison, or any other overloaded operator but a call operator, an
/// assignment and a conversion function, which have flags of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CppOperator {
    Comparison(ComparisonOperator),
    Overloaded(OverloadedOperator),
}

impl CppOperator {
    /// How C++ names it, `operator==` or `operator+`: what a member is
    /// called by, `receiver.operator+(arg)`.
    pub const fn cpp_name(self) -> &'static str {
        match self {
            Self::Comparison(operator) => comparison_operator_cpp_name(operator),
            Self::Overloaded(operator) => overloaded_operator_cpp_name(operator),
        }
    }

    pub const fn comparison(self) -> Option<ComparisonOperator> {
        match self {
            Self::Comparison(operator) => Some(operator),
            Self::Overloaded(_) => None,
        }
    }

    pub const fn overloaded(self) -> Option<OverloadedOperator> {
        match self {
            Self::Comparison(_) => None,
            Self::Overloaded(operator) => Some(operator),
        }
    }
}

/// How C++ names an overloaded operator. Unary and binary `operator-` share
/// one name, as do prefix and postfix `operator++`.
pub const fn overloaded_operator_cpp_name(operator: OverloadedOperator) -> &'static str {
    match operator {
        OverloadedOperator::Add | OverloadedOperator::Pos => "operator+",
        OverloadedOperator::Sub | OverloadedOperator::Neg => "operator-",
        OverloadedOperator::Mul | OverloadedOperator::Deref => "operator*",
        OverloadedOperator::Div => "operator/",
        OverloadedOperator::Rem => "operator%",
        OverloadedOperator::BitAnd | OverloadedOperator::AddressOf => "operator&",
        OverloadedOperator::BitOr => "operator|",
        OverloadedOperator::BitXor => "operator^",
        OverloadedOperator::Shl => "operator<<",
        OverloadedOperator::Shr => "operator>>",
        OverloadedOperator::AddAssign => "operator+=",
        OverloadedOperator::SubAssign => "operator-=",
        OverloadedOperator::MulAssign => "operator*=",
        OverloadedOperator::DivAssign => "operator/=",
        OverloadedOperator::RemAssign => "operator%=",
        OverloadedOperator::BitAndAssign => "operator&=",
        OverloadedOperator::BitOrAssign => "operator|=",
        OverloadedOperator::BitXorAssign => "operator^=",
        OverloadedOperator::ShlAssign => "operator<<=",
        OverloadedOperator::ShrAssign => "operator>>=",
        OverloadedOperator::Not => "operator!",
        OverloadedOperator::Complement => "operator~",
        OverloadedOperator::PreIncrement | OverloadedOperator::PostIncrement => "operator++",
        OverloadedOperator::PreDecrement | OverloadedOperator::PostDecrement => "operator--",
        OverloadedOperator::Subscript => "operator[]",
        OverloadedOperator::Arrow => "operator->",
        OverloadedOperator::ArrowStar => "operator->*",
        OverloadedOperator::Comma => "operator,",
        OverloadedOperator::LogicalAnd => "operator&&",
        OverloadedOperator::LogicalOr => "operator||",
        OverloadedOperator::New => "operator new",
        OverloadedOperator::NewArray => "operator new[]",
        OverloadedOperator::Delete => "operator delete",
        OverloadedOperator::DeleteArray => "operator delete[]",
        OverloadedOperator::Literal => "operator\"\"",
        OverloadedOperator::CoAwait => "operator co_await",
    }
}

/// The name autocxx binds an operator under where the class is its first
/// operand. A refused operator's note goes under this name too.
pub const fn overloaded_operator_rust_name(operator: OverloadedOperator) -> &'static str {
    match operator {
        OverloadedOperator::Add => "operator_add",
        OverloadedOperator::Sub => "operator_sub",
        OverloadedOperator::Mul => "operator_mul",
        OverloadedOperator::Div => "operator_div",
        OverloadedOperator::Rem => "operator_rem",
        OverloadedOperator::BitAnd => "operator_bitand",
        OverloadedOperator::BitOr => "operator_bitor",
        OverloadedOperator::BitXor => "operator_bitxor",
        OverloadedOperator::Shl => "operator_shl",
        OverloadedOperator::Shr => "operator_shr",
        OverloadedOperator::AddAssign => "operator_add_assign",
        OverloadedOperator::SubAssign => "operator_sub_assign",
        OverloadedOperator::MulAssign => "operator_mul_assign",
        OverloadedOperator::DivAssign => "operator_div_assign",
        OverloadedOperator::RemAssign => "operator_rem_assign",
        OverloadedOperator::BitAndAssign => "operator_bitand_assign",
        OverloadedOperator::BitOrAssign => "operator_bitor_assign",
        OverloadedOperator::BitXorAssign => "operator_bitxor_assign",
        OverloadedOperator::ShlAssign => "operator_shl_assign",
        OverloadedOperator::ShrAssign => "operator_shr_assign",
        OverloadedOperator::Neg => "operator_neg",
        OverloadedOperator::Pos => "operator_pos",
        OverloadedOperator::Not => "operator_not",
        OverloadedOperator::Complement => "operator_compl",
        OverloadedOperator::Deref => "operator_deref",
        OverloadedOperator::AddressOf => "operator_address_of",
        OverloadedOperator::PreIncrement => "operator_inc",
        OverloadedOperator::PreDecrement => "operator_dec",
        OverloadedOperator::PostIncrement => "operator_post_inc",
        OverloadedOperator::PostDecrement => "operator_post_dec",
        OverloadedOperator::Subscript => "operator_index",
        OverloadedOperator::Arrow => "operator_arrow",
        OverloadedOperator::ArrowStar => "operator_arrow_star",
        OverloadedOperator::Comma => "operator_comma",
        OverloadedOperator::LogicalAnd => "operator_and",
        OverloadedOperator::LogicalOr => "operator_or",
        OverloadedOperator::New => "operator_new",
        OverloadedOperator::NewArray => "operator_new_array",
        OverloadedOperator::Delete => "operator_delete",
        OverloadedOperator::DeleteArray => "operator_delete_array",
        OverloadedOperator::Literal => "operator_literal",
        OverloadedOperator::CoAwait => "operator_co_await",
    }
}

/// The name autocxx binds a binary operator under where the class is its
/// second operand and the first is not a class it binds: `operator_radd` for
/// `operator+(long, const X&)`. `None` for an operator with no such form.
pub const fn reflected_operator_rust_name(operator: OverloadedOperator) -> Option<&'static str> {
    Some(match operator {
        OverloadedOperator::Add => "operator_radd",
        OverloadedOperator::Sub => "operator_rsub",
        OverloadedOperator::Mul => "operator_rmul",
        OverloadedOperator::Div => "operator_rdiv",
        OverloadedOperator::Rem => "operator_rrem",
        OverloadedOperator::BitAnd => "operator_rbitand",
        OverloadedOperator::BitOr => "operator_rbitor",
        OverloadedOperator::BitXor => "operator_rbitxor",
        OverloadedOperator::Shl => "operator_rshl",
        OverloadedOperator::Shr => "operator_rshr",
        _ => return None,
    })
}

/// The name of the method a stream operator over a standard stream becomes on
/// the class it writes or reads: `write_to` for
/// `std::ostream& operator<<(std::ostream&, const X&)`, `read_from` for
/// `std::istream& operator>>(std::istream&, X&)`.
pub const fn stream_operator_rust_name(operator: OverloadedOperator) -> Option<&'static str> {
    match operator {
        OverloadedOperator::Shl => Some("write_to"),
        OverloadedOperator::Shr => Some("read_from"),
        _ => None,
    }
}

/// Whether the operator's last parameter is the `int` C++ uses to tell a
/// postfix increment or decrement from the prefix one, which no caller passes.
pub const fn is_postfix(operator: OverloadedOperator) -> bool {
    matches!(
        operator,
        OverloadedOperator::PostIncrement | OverloadedOperator::PostDecrement
    )
}

/// Why autocxx binds no method for an operator of this kind, `None` for one
/// it binds.
pub const fn refused_operator(operator: OverloadedOperator) -> Option<OperatorRefusal> {
    Some(match operator {
        OverloadedOperator::Arrow => OperatorRefusal::Arrow,
        OverloadedOperator::AddressOf => OperatorRefusal::AddressOf,
        OverloadedOperator::Comma => OperatorRefusal::Comma,
        OverloadedOperator::LogicalAnd | OverloadedOperator::LogicalOr => {
            OperatorRefusal::ShortCircuit
        }
        OverloadedOperator::ArrowStar => OperatorRefusal::ArrowStar,
        OverloadedOperator::New
        | OverloadedOperator::NewArray
        | OverloadedOperator::Delete
        | OverloadedOperator::DeleteArray => OperatorRefusal::Allocation,
        OverloadedOperator::Literal => OperatorRefusal::Literal,
        OverloadedOperator::CoAwait => OperatorRefusal::CoAwait,
        OverloadedOperator::Add
        | OverloadedOperator::Sub
        | OverloadedOperator::Mul
        | OverloadedOperator::Div
        | OverloadedOperator::Rem
        | OverloadedOperator::BitAnd
        | OverloadedOperator::BitOr
        | OverloadedOperator::BitXor
        | OverloadedOperator::Shl
        | OverloadedOperator::Shr
        | OverloadedOperator::AddAssign
        | OverloadedOperator::SubAssign
        | OverloadedOperator::MulAssign
        | OverloadedOperator::DivAssign
        | OverloadedOperator::RemAssign
        | OverloadedOperator::BitAndAssign
        | OverloadedOperator::BitOrAssign
        | OverloadedOperator::BitXorAssign
        | OverloadedOperator::ShlAssign
        | OverloadedOperator::ShrAssign
        | OverloadedOperator::Neg
        | OverloadedOperator::Pos
        | OverloadedOperator::Not
        | OverloadedOperator::Complement
        | OverloadedOperator::Deref
        | OverloadedOperator::PreIncrement
        | OverloadedOperator::PreDecrement
        | OverloadedOperator::PostIncrement
        | OverloadedOperator::PostDecrement
        | OverloadedOperator::Subscript => return None,
    })
}

/// Why autocxx binds no method for an operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorRefusal {
    Arrow,
    AddressOf,
    Comma,
    ShortCircuit,
    ArrowStar,
    Allocation,
    Literal,
    CoAwait,
    /// An operator template, or one C++ declares in a class template.
    Template,
    /// One bindgen declined, deleted or private, which nothing may call.
    Declined,
    /// A friend of a class template which bindgen reports nothing of to bind
    /// on an instantiation: an operator template, or one it made no function
    /// of.
    FriendOfClassTemplate,
}

impl Display for OperatorRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Arrow => "C++ applies `operator->` to what it returns until it reaches a pointer, which no Rust method can do, and a `Deref` impl would let every method of the target shadow the class's own. Add a named C++ method which returns the pointer, and bind that instead.",
            Self::AddressOf => "a unary `operator&` replaces what taking an object's address means in C++, and Rust's `&` cannot be overloaded. Add a named C++ method which does what the operator does, and bind that instead.",
            Self::Comma => "Rust has no comma operator for `operator,` to stand for. Add a named C++ method which does what the operator does, and bind that instead.",
            Self::ShortCircuit => "an overloaded `operator&&` or `operator||` evaluates both its operands, where Rust's `&&` and `||` stop at the first which decides. Add a named C++ method which does what the operator does, and bind that instead.",
            Self::ArrowStar => "Rust has no pointers to members for `operator->*` to apply. Add a named C++ method which does what the operator does, and bind that instead.",
            Self::Allocation => "an allocation or deallocation function is called by a new-expression or delete-expression, never on an object, and autocxx allocates C++ objects through its own.",
            Self::Literal => "a literal operator is called by a literal written with its suffix, which Rust code cannot write. Call a named C++ function which returns the value instead.",
            Self::CoAwait => "`operator co_await` is called by a C++ coroutine awaiting the object, which Rust code cannot be.",
            Self::Template => "it is a template, or a member of a class template, and nothing autocxx generates can choose its template arguments. Add a non-template C++ function which calls it, and bind that instead.",
            Self::Declined => "bindgen generated no function for it, so autocxx has nothing to bind: it is deleted, or bindgen declined it.",
            Self::FriendOfClassTemplate => "it is a friend of the class template this type instantiates which autocxx cannot bind on the instantiation: an operator template, whose own template arguments nothing autocxx generates can choose, or a friend of a partial specialization, or one bindgen generated nothing for. Add a non-template C++ function which applies the operator to this instantiation, and bind that instead.",
        })
    }
}

/// Why autocxx binds no method for an overloaded operator it found a class
/// for.
#[derive(Clone, Copy, Debug)]
pub enum OperatorWithheld {
    /// `consteval`: called with constant arguments only, its address never
    /// taken outside a constant expression.
    Consteval,
    /// The operand the receiver stands for is an rvalue reference, which the
    /// receiver of a method, a reference to an object which stays where it
    /// is, cannot be handed as.
    ReceiverByRvalueReference,
    /// The operand the receiver stands for is the class by value, and the
    /// class has no public copy constructor to copy the receiver with.
    ReceiverNotCopyable,
    /// The operand the receiver stands for is a class template instantiation
    /// by value, whose copy constructor nothing reports.
    ReceiverCopyUnknown,
    /// A hidden friend declared in a class neither operand is, which
    /// argument-dependent lookup on the operands need not search.
    FriendOfAnotherClass,
    /// A hidden friend beside another declaration of its operator over
    /// operands of the same types, which the operator expression may select.
    Contested,
    /// The first operand is not a class autocxx binds, and the operator has
    /// no reflected form for the second to take.
    NoReflectedForm,
    /// It operates on enumerations and on no class autocxx binds.
    EnumerationOperands,
    /// None of its operands is a class or an enumeration autocxx binds.
    NoBoundOperand,
    /// Of a kind autocxx binds no method for.
    Refused(OperatorRefusal),
}

impl Display for OperatorWithheld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Consteval => f.write_str("it is consteval: C++ calls an immediate function with constant arguments only, never taking its address outside a constant expression, so nothing called at run time may call it."),
            Self::ReceiverByRvalueReference => f.write_str("the operand the method's receiver stands for takes the class by rvalue reference, which the receiver of a method, a reference to an object which stays where it is, cannot be handed as. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::ReceiverNotCopyable => f.write_str("the operand the method's receiver stands for takes the class by value, and the class has no public copy constructor to copy the receiver with. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::ReceiverCopyUnknown => f.write_str("the operand the method's receiver stands for takes this class template instantiation by value, and whether the instantiation has a public copy constructor to copy the receiver with is not known: bindgen reports the class template's members, never those of an instantiation. Add a named C++ function which takes the instantiation by reference, and bind that instead."),
            Self::FriendOfAnotherClass => f.write_str("it is a friend defined in a class, which only argument-dependent lookup finds, declared in a class neither of its operands is. That lookup searches the classes of the operands, so the operator expression need not call it. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::Contested => f.write_str("it is a friend defined in a class, which only argument-dependent lookup finds, or a postfix operator, so autocxx could call it only as C++ code writes the operator, and C++ declares another function of this operator over operands of the same types, which that expression may call instead. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::NoReflectedForm => f.write_str("its first operand is not a class autocxx binds, so the method would be its second operand's, and the operator has no reflected form for that. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::EnumerationOperands => f.write_str("it operates on enumerations and on no class autocxx binds, and autocxx binds an operator only as a method of a class: an enumeration may be a Rust `enum`, and a value such an operator returns, flags combined, need not be one of its variants. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::NoBoundOperand => f.write_str("none of its operands is a class or an enumeration autocxx generates a type for, so there is nothing for it to be a method of. Add a named C++ function which does what the operator does, and bind that instead."),
            Self::Refused(refusal) => refusal.fmt(f),
        }
    }
}
