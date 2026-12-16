// Copyright 2021 Google LLC
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! In-place constructors.
//!
//! This module provides a range of helpers such as [`new::by()`] and
//! [`new::from()`] for creating constructors. It is preferred style to
//! `use autocxx::moveit::new;` and refer to these helpers with a `new::` prefix.

use core::convert::Infallible;
use core::mem;
use core::mem::MaybeUninit;
use core::ops::Deref;
use core::pin::Pin;
use core::ptr;

#[cfg(doc)]
use {crate::moveit::new, core::ops::DerefMut};

use std::{boxed::Box, rc::Rc, sync::Arc};

mod copy_new;
mod factories;
mod move_new;

mod impls;

pub use copy_new::*;
pub use factories::*;
pub use move_new::*;

/// An in-place constructor for a particular type.
///
/// # Safety
///
/// [`New::new()`] must leave its destination argument in a valid, initialized
/// state when it returns. If it unwinds instead, it must leave the destination
/// uninitialized, having destroyed anything it constructed there: the storage
/// may then be released without running a destructor.
#[must_use = "`New`s do nothing until emplaced into storage"]
pub unsafe trait New: Sized {
    /// The type to construct.
    type Output;
    /// Construct a new value using the arguments stored in `self`.
    ///
    /// # Safety
    ///
    /// `this` must be freshly-created memory; this function must not
    /// be used to mutate a previously-pinned pointer that has had `self: Pin`
    /// functions called on it.
    // The name is public API, and every generated constructor implements it.
    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)]
    unsafe fn new(self, this: Pin<&mut MaybeUninit<Self::Output>>);

    /// Adds a post-construction operation.
    ///
    /// This function wraps `self` in an another [`New`] type which will call
    /// `post` once the main emplacement operation is complete. This is most
    /// useful for the case where creation of the value itself does not depend
    /// on the final address, but where some address-sensitive setup may want
    /// to occur; this can help minimize the scope (or even need for) `unsafe`.
    ///
    /// This function is best combined with other helpers:
    ///
    /// ```
    /// # use autocxx::moveit::{new, moveit, New};
    /// # use std::pin::Pin;
    /// pub struct MyType { /* ... */ }
    ///
    /// impl MyType {
    ///   pub fn new() -> impl New<Output = Self> {
    ///     new::of(MyType { /* ... */ }).with(|this| {
    ///       // Address-sensitive setup can occur here.
    ///     })
    ///   }
    /// }
    /// ```
    ///
    /// Note: The return value of this function should not be relied upon; a
    /// future version will replace it with `impl New`.
    fn with<F>(self, post: F) -> With<Self, F>
    where
        F: FnOnce(Pin<&mut Self::Output>),
    {
        With(self, post)
    }
}

/// An in-place constructor for a particular type, which can potentially fail.
///
/// Emplacing a `TryNew` may allocate even when construction fails; prefer to
/// use `Result<impl New>` when possible, instead.
///
/// # Safety
///
/// [`TryNew::try_new()`] must leave its destination argument in a valid,
/// initialized state when it returns `Ok`. When it returns `Err` or unwinds, it
/// must leave the destination uninitialized, having destroyed anything it
/// constructed there: the storage may then be released without running a
/// destructor.
#[must_use = "`New`s do nothing until emplaced into storage"]
pub unsafe trait TryNew: Sized {
    /// The type to construct.
    type Output;
    /// The error the construction operation may return.
    type Error;
    /// Try to construct a new value using the arguments stored in `self`.
    ///
    /// # Safety
    ///
    /// `this` must be freshly-created memory; this function must not
    /// be used to mutate a previously-pinned pointer that has had `self: Pin`
    /// functions called on it.
    unsafe fn try_new(self, this: Pin<&mut MaybeUninit<Self::Output>>) -> Result<(), Self::Error>;

    /// Adds a post-construction operation.
    ///
    /// This function is analogous to [`New::with()`]; see its documentation for
    /// more information.
    ///
    /// Note: The return value of this function should not be relied upon; a
    /// future version will replace it with `impl TryNew`.
    fn with<F>(self, post: F) -> TryWith<Self, F> {
        TryWith(self, post)
    }
}

unsafe impl<N: New> TryNew for N {
    type Output = N::Output;
    type Error = Infallible;
    unsafe fn try_new(self, this: Pin<&mut MaybeUninit<Self::Output>>) -> Result<(), Self::Error> {
        // SAFETY: `try_new`'s contract on `this` is `new`'s.
        unsafe { self.new(this) };
        Ok(())
    }
}

/// A pointer type that may be "emplaced" as a stable address which a [`New`] may be used to
/// construct a value with.
///
/// The `Emplace<T>::Output` type is usually either `Self` or `Pin<Self>` depending on the API of
/// `Self` with respect to [`DerefMut`].
///
/// For example, `Arc<T>`, `Box<T>`, and `Rc<T>` are all `Emplace<T, Output = Pin<Self>>`.
///
/// However, `cxx::UniquePtr<T>: Emplace<T, Output = Self>`, since `cxx::UniquePtr<T>` already only
/// allows obtaining pinned mutable references to `T` due to its more restrictive API, and hence
/// `cxx::UniquePtr<T>` does not need to be pinned itself.
pub trait Emplace<T>: Sized + Deref {
    /// The stable address type within which a value of type `T` is emplaced.
    type Output: Deref<Target = Self::Target>;

    /// Constructs a new smart pointer and emplaces `n` into its storage.
    fn emplace<N: New<Output = T>>(n: N) -> Self::Output {
        match Self::try_emplace(n) {
            Ok(x) => x,
            Err(e) => match e {},
        }
    }

    /// Constructs a new smart pointer and tries to emplace `n` into its storage.
    fn try_emplace<N: TryNew<Output = T>>(n: N) -> Result<Self::Output, N::Error>;
}

impl<T> Emplace<T> for Box<T> {
    type Output = Pin<Self>;

    fn try_emplace<N: TryNew<Output = T>>(n: N) -> Result<Self::Output, N::Error> {
        let mut uninit = Box::new(MaybeUninit::<T>::uninit());
        unsafe {
            let pinned = Pin::new_unchecked(&mut *uninit);
            n.try_new(pinned)?;
            Ok(Pin::new_unchecked(Box::from_raw(
                Box::into_raw(uninit).cast::<T>(),
            )))
        }
    }
}

impl<T> Emplace<T> for Rc<T> {
    type Output = Pin<Self>;

    fn try_emplace<N: TryNew<Output = T>>(n: N) -> Result<Self::Output, N::Error> {
        let uninit = Rc::new(MaybeUninit::<T>::uninit());
        unsafe {
            let pinned = Pin::new_unchecked(&mut *(Rc::as_ptr(&uninit) as *mut _));
            n.try_new(pinned)?;
            Ok(Pin::new_unchecked(Rc::from_raw(
                Rc::into_raw(uninit).cast::<T>(),
            )))
        }
    }
}

impl<T> Emplace<T> for Arc<T> {
    type Output = Pin<Self>;

    fn try_emplace<N: TryNew<Output = T>>(n: N) -> Result<Self::Output, N::Error> {
        let uninit = Arc::new(MaybeUninit::<T>::uninit());
        unsafe {
            let pinned = Pin::new_unchecked(&mut *(Arc::as_ptr(&uninit) as *mut _));
            n.try_new(pinned)?;
            Ok(Pin::new_unchecked(Arc::from_raw(
                Arc::into_raw(uninit).cast::<T>(),
            )))
        }
    }
}

/// Destroys the value it points at when dropped, unless forgotten first.
struct DropOnUnwind<T>(*mut T);

impl<T> Drop for DropOnUnwind<T> {
    fn drop(&mut self) {
        // SAFETY: the guard is created over an initialized value and is
        // forgotten once that value is to be kept.
        unsafe { ptr::drop_in_place(self.0) };
    }
}

#[doc(hidden)]
pub struct With<N, F>(N, F);

unsafe impl<N: New, F> New for With<N, F>
where
    F: FnOnce(Pin<&mut N::Output>),
{
    type Output = N::Output;
    #[inline]
    unsafe fn new(self, mut this: Pin<&mut MaybeUninit<Self::Output>>) {
        // SAFETY: the caller's contract on `this` is passed on unchanged.
        unsafe { self.0.new(this.as_mut()) };
        // SAFETY: the pointer is only used in place, never to move the value.
        let value = unsafe { this.get_unchecked_mut() }.as_mut_ptr();
        let guard = DropOnUnwind(value);
        // SAFETY: `new()` has returned, so the value is initialized, and it
        // stays where it is.
        (self.1)(unsafe { Pin::new_unchecked(&mut *value) });
        mem::forget(guard);
    }
}

#[doc(hidden)]
pub struct TryWith<N, F>(N, F);

unsafe impl<N: TryNew, F> TryNew for TryWith<N, F>
where
    F: FnOnce(Pin<&mut N::Output>) -> Result<(), N::Error>,
{
    type Output = N::Output;
    type Error = N::Error;
    #[inline]
    unsafe fn try_new(
        self,
        mut this: Pin<&mut MaybeUninit<Self::Output>>,
    ) -> Result<(), Self::Error> {
        // SAFETY: the caller's contract on `this` is passed on unchanged.
        unsafe { self.0.try_new(this.as_mut()) }?;
        // SAFETY: the pointer is only used in place, never to move the value.
        let value = unsafe { this.get_unchecked_mut() }.as_mut_ptr();
        let guard = DropOnUnwind(value);
        // SAFETY: `try_new()` returned `Ok`, so the value is initialized, and
        // it stays where it is.
        let outcome = (self.1)(unsafe { Pin::new_unchecked(&mut *value) });
        if outcome.is_ok() {
            mem::forget(guard);
        }
        outcome
    }
}

/// A swappable type, which is able to efficiently swap the contents of two of
/// its values.
///
/// Unlike [`New`], `Swap` is safe, because it does not impose any requirements
/// on the swapped pointers.
///
/// It is possible to implement swapping with a source type that isn't `Self`.
///
/// The implementations for `std` types swap bitwise, so they exist only for
/// [`Unpin`] types; swapping two pinned values bitwise would move them:
/// ```
/// fn swappable<T: autocxx::moveit::new::Swap>() {}
/// swappable::<Option<i32>>();
/// ```
/// ```compile_fail,E0277
/// fn swappable<T: autocxx::moveit::new::Swap>() {}
/// swappable::<Option<std::marker::PhantomPinned>>();
/// ```
pub trait Swap<Rhs = Self> {
    /// Swaps the contents of `self` and `src` without running any destructors.
    fn swap_with(self: Pin<&mut Self>, src: Pin<&mut Rhs>);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use std::pin::Pin;

    use super::{Emplace, New, TryNew};
    use crate::moveit::new;

    /// Counts how often a value is dropped.
    struct CountsDrops<'a>(&'a Cell<usize>);

    impl Drop for CountsDrops<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn a_failing_try_with_step_destroys_the_value() {
        let drops = Cell::new(0);
        let built = new::try_by(|| Ok::<_, &str>(CountsDrops(&drops)));
        let outcome = Box::try_emplace(TryNew::with(built, |_: Pin<&mut CountsDrops<'_>>| {
            Err("no")
        }));
        assert!(outcome.is_err());
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn a_panicking_with_step_destroys_the_value() {
        let drops = Cell::new(0);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            Box::emplace(New::with(new::of(CountsDrops(&drops)), |_| panic!("no")))
        }));
        assert!(outcome.is_err());
        assert_eq!(drops.get(), 1);
    }

    /// A pointer whose destructor panics after the copy has been made.
    struct PanicsOnDrop<'a>(CountsDrops<'a>);

    impl<'a> core::ops::Deref for PanicsOnDrop<'a> {
        type Target = CountsDrops<'a>;
        fn deref(&self) -> &CountsDrops<'a> {
            &self.0
        }
    }

    impl Drop for PanicsOnDrop<'_> {
        fn drop(&mut self) {
            panic!("the source pointer panicked");
        }
    }

    // SAFETY: `copy_new` initializes `this` and cannot unwind.
    unsafe impl super::CopyNew for CountsDrops<'_> {
        unsafe fn copy_new(src: &Self, this: Pin<&mut core::mem::MaybeUninit<Self>>) {
            // SAFETY: the value is written in place, never moved.
            unsafe { this.get_unchecked_mut() }.write(CountsDrops(src.0));
        }
    }

    #[test]
    fn a_copy_whose_source_panics_on_drop_destroys_the_copy() {
        let drops = Cell::new(0);
        let source = PanicsOnDrop(CountsDrops(&drops));
        let outcome = catch_unwind(AssertUnwindSafe(|| Box::emplace(new::copy(source))));
        assert!(outcome.is_err());
        assert_eq!(drops.get(), 2, "the source's value and the copy");
    }

    // SAFETY: the value is moved bitwise into `this`, and `src` is consumed.
    unsafe impl super::MoveNew for CountsDrops<'_> {
        unsafe fn move_new(
            src: Pin<crate::moveit::MoveRef<Self>>,
            this: Pin<&mut core::mem::MaybeUninit<Self>>,
        ) {
            // SAFETY: the source is consumed whole and the destination is
            // written in place.
            let src = unsafe { Pin::into_inner_unchecked(src) };
            // SAFETY: as above.
            unsafe { this.get_unchecked_mut() }.write(crate::moveit::MoveRef::into_inner(src));
        }
    }

    /// An owning pointer whose storage panics when it is released.
    struct PanickyBox<'a>(Box<CountsDrops<'a>>);

    impl<'a> core::ops::Deref for PanickyBox<'a> {
        type Target = CountsDrops<'a>;
        fn deref(&self) -> &CountsDrops<'a> {
            &self.0
        }
    }

    struct PanickyStorage<'a>(Box<core::mem::MaybeUninit<CountsDrops<'a>>>);

    impl Drop for PanickyStorage<'_> {
        fn drop(&mut self) {
            panic!("the source's storage panicked");
        }
    }

    impl<'a> crate::moveit::AsMove for PanickyBox<'a> {
        type Storage = PanickyStorage<'a>;

        fn as_move<'frame>(
            self,
            storage: crate::moveit::slot::DroppingSlot<'frame, Self::Storage>,
        ) -> Pin<crate::moveit::MoveRef<'frame, CountsDrops<'a>>>
        where
            Self: 'frame,
        {
            // SAFETY: the same allocation, viewed as not yet initialized so
            // that releasing the storage does not drop the value.
            let cast = unsafe {
                Box::from_raw(
                    Box::into_raw(self.0).cast::<core::mem::MaybeUninit<CountsDrops<'a>>>(),
                )
            };
            let (storage, flag) = storage.put(PanickyStorage(cast));
            // SAFETY: the box holds the value, which the `MoveRef` now owns;
            // the slot releases the storage once the flag is lowered.
            crate::moveit::MoveRef::into_pin(unsafe {
                crate::moveit::MoveRef::new_unchecked(storage.0.assume_init_mut(), flag)
            })
        }
    }

    #[test]
    fn a_move_whose_source_storage_panics_destroys_the_moved_value() {
        let drops = Cell::new(0);
        let source = PanickyBox(Box::new(CountsDrops(&drops)));
        let outcome = catch_unwind(AssertUnwindSafe(|| Box::emplace(new::mov(source))));
        assert!(outcome.is_err());
        assert_eq!(drops.get(), 1);
    }
}
