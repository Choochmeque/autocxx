// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Storing the result of a C++ constructor which may throw.
//!
//! A constructor named by the `throws!` directive hands back a
//! [`moveit::new::TryNew`] rather than a [`moveit::new::New`]: constructing it
//! into a place may fail, and when it does the place is left uninitialized.
//! This module provides the ways to store one in a [`cxx::UniquePtr`] or a
//! [`Box`]; on the stack, [`moveit::slot!`] and [`moveit::Slot::try_emplace`]
//! do the same. Each gives back a `Result` and, on `Err`, releases the storage
//! without running a destructor for the object which was never constructed.

use std::pin::Pin;

use crate::moveit;
use cxx::memory::UniquePtrTarget;
use cxx::UniquePtr;
use moveit::new::TryNew;
use moveit::{Emplace, MakeCppStorage};

use crate::CppPin;

/// Emplaces a [`moveit::new::TryNew`] - what a `throws!` constructor hands
/// back - into a [`cxx::UniquePtr`]. Automatically imported by the autocxx
/// prelude.
///
/// This is the fallible counterpart of [`crate::WithinUniquePtr`]. Every
/// infallible [`moveit::new::New`] is also a `TryNew` whose error is
/// [`std::convert::Infallible`], so this trait is available on those too; the
/// `Result` it hands back for one of those can only ever be `Ok`.
pub trait TryWithinUniquePtr {
    /// The type being constructed.
    type Inner: UniquePtrTarget + MakeCppStorage;
    /// What construction fails with. For a `throws!` constructor this is
    /// [`crate::Exception`].
    type Error;
    /// Create this item within a [`cxx::UniquePtr`], or report why the C++
    /// constructor refused to make it.
    ///
    /// If the constructor throws, the heap block allocated for the object is
    /// freed without any destructor being run on it: the object never came
    /// into existence, and C++ has already destroyed whichever of its
    /// sub-objects had been constructed by the time the exception was thrown.
    ///
    /// # Errors
    ///
    /// Returns the constructor's error: for a `throws!` constructor, the
    /// [`crate::Exception`] it threw.
    fn try_within_unique_ptr(self) -> Result<UniquePtr<Self::Inner>, Self::Error>;
}

impl<N, T> TryWithinUniquePtr for N
where
    N: TryNew<Output = T>,
    T: UniquePtrTarget + MakeCppStorage,
{
    type Inner = T;
    type Error = N::Error;
    fn try_within_unique_ptr(self) -> Result<UniquePtr<T>, N::Error> {
        UniquePtr::try_emplace(self)
    }
}

/// Emplaces a [`moveit::new::TryNew`] - what a `throws!` constructor hands
/// back - into a [`Box`] or a [`CppPin`]. Automatically imported by the autocxx
/// prelude.
///
/// This is the fallible counterpart of [`crate::WithinBox`]. Every infallible
/// [`moveit::new::New`] is also a `TryNew` whose error is
/// [`std::convert::Infallible`], so this trait is available on those too; the
/// `Result` it hands back for one of those can only ever be `Ok`.
pub trait TryWithinBox {
    /// The type being constructed.
    type Inner;
    /// What construction fails with. For a `throws!` constructor this is
    /// [`crate::Exception`].
    type Error;
    /// Create this item inside a pinned box, or report why the C++ constructor
    /// refused to make it.
    ///
    /// If the constructor throws, the box's storage is released without any
    /// destructor being run on it.
    ///
    /// # Errors
    ///
    /// Returns the constructor's error: for a `throws!` constructor, the
    /// [`crate::Exception`] it threw.
    fn try_within_box(self) -> Result<Pin<Box<Self::Inner>>, Self::Error>;
    /// Create this item inside a [`CppPin`], or report why the C++ constructor
    /// refused to make it.
    ///
    /// # Errors
    ///
    /// Returns the constructor's error: for a `throws!` constructor, the
    /// [`crate::Exception`] it threw.
    fn try_within_cpp_pin(self) -> Result<CppPin<Self::Inner>, Self::Error>;
}

impl<N, T> TryWithinBox for N
where
    N: TryNew<Output = T>,
{
    type Inner = T;
    type Error = N::Error;
    fn try_within_box(self) -> Result<Pin<Box<T>>, N::Error> {
        Box::try_emplace(self)
    }
    fn try_within_cpp_pin(self) -> Result<CppPin<T>, N::Error> {
        Ok(CppPin::from_pinned_box(Box::try_emplace(self)?))
    }
}

#[cfg(test)]
mod tests {
    use super::TryWithinBox;
    use crate::moveit::new;
    use crate::moveit::slot;
    use std::cell::Cell;

    thread_local! {
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }

    struct CountsItsDrops;

    impl Drop for CountsItsDrops {
        fn drop(&mut self) {
            DROPS.with(|d| d.set(d.get() + 1));
        }
    }

    fn drops() -> usize {
        DROPS.with(std::cell::Cell::get)
    }

    /// A constructor which fails part-way, as a throwing C++ one does. The
    /// place is left untouched, which is what [`moveit::new::TryNew`] requires
    /// of an `Err` return.
    fn refuses<T>() -> impl crate::moveit::new::TryNew<Output = T, Error = &'static str> {
        // SAFETY: the closure never writes to `this`, and returns `Err`, which
        // is exactly the case in which `TryNew` permits the place to be left
        // uninitialized.
        unsafe { new::try_by_raw(|_| Err("no")) }
    }

    /// A throwing constructor's failure on the stack is reported rather than
    /// aborting the process. Reaching the assertion at all is most of the
    /// test.
    #[test]
    fn a_failed_stack_construction_is_reported_rather_than_fatal() {
        let before = drops();
        {
            slot!(storage);
            let outcome = storage.try_emplace(refuses::<CountsItsDrops>());
            assert_eq!(outcome.err(), Some("no"));
        }
        assert_eq!(
            drops(),
            before,
            "nothing was constructed, so nothing to drop"
        );
    }

    #[test]
    fn a_stack_constructed_object_is_destroyed_at_the_end_of_its_scope() {
        let before = drops();
        {
            slot!(storage);
            let obj = storage
                .try_emplace(new::try_by(|| Ok::<_, &str>(CountsItsDrops)))
                .expect("this constructor succeeds");
            assert_eq!(drops(), before, "still alive inside its scope");
            drop(obj);
            assert_eq!(drops(), before + 1);
        }
        assert_eq!(drops(), before + 1, "and destroyed exactly once");
    }

    /// The slot can be given an explicit type.
    #[test]
    fn a_stack_slot_may_name_its_type() {
        slot!(storage: i32);
        let n = storage
            .try_emplace(new::try_from::<i32, i64>(7))
            .expect("7 fits in an i32");
        assert_eq!(*n, 7);
    }

    /// Several slots at once, and slots named after the macro's own internal
    /// bindings - which macro hygiene keeps separate, so that a caller's
    /// `uninit` is their own.
    #[test]
    fn stack_slots_do_not_collide_with_each_other_or_with_the_caller() {
        let uninit = 1i64;
        slot!(trap: i32, storage: i32);
        let first = trap
            .try_emplace(new::try_from::<i32, i64>(uninit))
            .expect("1 fits in an i32");
        let second = storage
            .try_emplace(new::try_from::<i32, i64>(2))
            .expect("2 fits in an i32");
        assert_eq!((*first, *second), (1, 2));
    }

    #[test]
    fn a_failed_boxed_construction_frees_the_box_without_destroying_anything() {
        let before = drops();
        let outcome = refuses::<CountsItsDrops>().try_within_box();
        assert!(outcome.is_err());
        assert_eq!(drops(), before);
    }

    #[test]
    fn a_boxed_construction_which_succeeds_yields_the_object() {
        let before = drops();
        {
            let obj = new::try_by(|| Ok::<_, &str>(CountsItsDrops))
                .try_within_box()
                .expect("this constructor succeeds");
            assert_eq!(drops(), before);
            drop(obj);
        }
        assert_eq!(drops(), before + 1);
    }
}
