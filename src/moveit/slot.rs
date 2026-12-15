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

//! Explicit stack slots, which can be used for stack emplacement.
//!
//! A [`Slot`] is uninitialized storage on the stack that can be manipulated
//! explicitly. Notionally, a [`Slot<T>`] represents a `let x: T;` in some
//! function's stack.
//!
//! [`Slot`]s mut be created with the [`slot!()`] macro:
//! ```
//! # use autocxx::moveit::{slot};
//! slot!(storage);
//! let mut x = storage.put(42);
//! *x /= 2;
//! assert_eq!(*x, 21);
//! ```
//! Unfortunately, due to the constrains of Rust today, it is not possible to
//! produce a [`Slot`] as part of a larger expression; since it needs to expand
//! to a `let` to bind the stack location, [`slot!()`] must be a statement, not
//! an expression.
//!
//! [`Slot`]s can also be used to implement a sort of "guaranteed RVO":
//! ```
//! # use autocxx::moveit::{slot, Slot, move_ref::MoveRef};
//! fn returns_on_the_stack(val: i32, storage: Slot<i32>) -> Option<MoveRef<i32>> {
//!   if val == 0 {
//!     return None
//!   }
//!   Some(storage.put(val))
//! }
//!
//! slot!(storage);
//! let val = returns_on_the_stack(42, storage);
//! assert_eq!(val.as_deref(), Some(&42));
//! ```
//!
//! [`Slot`]s provide a natural location for emplacing values on the stack.
//! The [`moveit!()`] macro is intended to make this operation
//! straight-forward.
//!
//! # [`DroppingSlot`]
//!
//! [`DroppingSlot`] is a support type similar to [`Slot`] that is used for
//! implementing [`DerefMove`], but which users should otherwise not construct
//! themselves (despite it being otherwise perfectly safe to do so).

use core::mem;
use core::mem::MaybeUninit;
use core::pin::Pin;
use core::ptr;

use crate::moveit::drop_flag::DropFlag;
use crate::moveit::move_ref::MoveRef;
use crate::moveit::new;
use crate::moveit::new::New;
use crate::moveit::new::TryNew;

#[cfg(doc)]
use {
    crate::moveit::{move_ref::DerefMove, moveit, slot},
    std::boxed::Box,
};

/// An empty slot on the stack into which a value could be emplaced.
///
/// The `'frame` lifetime refers to the lifetime of the stack frame this
/// `Slot`'s storage is allocated on.
///
/// See [`slot!()`] and [the module documentation][self].
pub struct Slot<'frame, T> {
    ptr: &'frame mut MaybeUninit<T>,
    drop_flag: DropFlag<'frame>,
}

impl<'frame, T> Slot<'frame, T> {
    /// Creates a new `Slot` with the given pointer as its basis.
    ///
    /// To safely construct a `Slot`, use [`slot!()`].
    ///
    /// # Safety
    ///
    /// `ptr` must not be outlived by any other pointers to its allocation.
    ///
    /// `drop_flag`'s value must be dead, and must be a drop flag governing
    /// the destruction of `ptr`'s storage in an appropriate manner as described
    /// in [`moveit::drop_flag`][crate::moveit::drop_flag].
    pub unsafe fn new_unchecked(
        ptr: &'frame mut MaybeUninit<T>,
        drop_flag: DropFlag<'frame>,
    ) -> Self {
        Self { ptr, drop_flag }
    }

    /// Put `val` into this slot, returning a new [`MoveRef`].
    pub fn put(self, val: T) -> MoveRef<'frame, T> {
        unsafe {
            // SAFETY: Pinning is conserved by this operation.
            Pin::into_inner_unchecked(self.pin(val))
        }
    }

    /// Pin `val` into this slot, returning a new, pinned [`MoveRef`].
    pub fn pin(self, val: T) -> Pin<MoveRef<'frame, T>> {
        self.emplace(new::of(val))
    }

    /// Emplace `new` into this slot, returning a new, pinned [`MoveRef`].
    pub fn emplace<N: New<Output = T>>(self, new: N) -> Pin<MoveRef<'frame, T>> {
        match self.try_emplace(new) {
            Ok(x) => x,
            Err(e) => match e {},
        }
    }

    /// Try to emplace `new` into this slot, returning a new, pinned [`MoveRef`].
    ///
    /// If `new` fails, [`TryNew`] guarantees it left nothing constructed: the
    /// error is returned and the slot is left empty. If `new` panics, the
    /// process aborts when the slot's storage goes out of scope, as it does
    /// for any slot whose value was not destroyed.
    ///
    /// This is how a constructor which can fail - a `throws!` one in autocxx -
    /// is run on the stack:
    /// ```
    /// use autocxx::moveit::{new, slot};
    ///
    /// fn make_one() -> Result<i32, std::num::TryFromIntError> {
    ///     slot!(storage);
    ///     let n = storage.try_emplace(new::try_from::<i32, i64>(42))?;
    ///     Ok(*n)
    /// }
    /// # assert_eq!(make_one(), Ok(42));
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error `new` failed with.
    pub fn try_emplace<N: TryNew<Output = T>>(
        self,
        new: N,
    ) -> Result<Pin<MoveRef<'frame, T>>, N::Error> {
        // Raised before construction so that a panic inside `new` leaves it
        // raised.
        self.drop_flag.inc();
        // SAFETY: the slot's storage is fresh and is never moved.
        if let Err(e) = unsafe { new.try_new(Pin::new_unchecked(&mut *self.ptr)) } {
            // `TryNew` leaves nothing constructed on `Err`, so there is
            // nothing for a `MoveRef` to destroy and the flag goes back to
            // dead.
            self.drop_flag.dec_and_check_if_died();
            return Err(e);
        }
        // SAFETY: `try_new` returned `Ok`, so the storage is initialized, and
        // the raised flag is handed to the `MoveRef` which will lower it.
        Ok(MoveRef::into_pin(unsafe {
            MoveRef::new_unchecked(self.ptr.assume_init_mut(), self.drop_flag)
        }))
    }

    /// Converts this into a slot for a pinned `T`.
    ///
    /// This is safe, since this `Slot` owns the referenced data, and
    /// `Pin` is explicitly a `repr(transparent)` type.
    pub fn into_pinned(self) -> Slot<'frame, Pin<T>> {
        unsafe { self.cast() }
    }

    /// Converts this `Slot` from being a slot for a `T` to being a slot for
    /// some other type `U`.
    ///
    /// ```
    /// # use autocxx::moveit::{Slot, MoveRef};
    /// autocxx::moveit::slot!(place: u32);
    /// let foo: MoveRef<u16> = unsafe { place.cast::<u16>() }.put(42);
    /// ```
    ///
    /// # Safety
    ///
    /// `T` must have at least the size and alignment as `U`.
    pub unsafe fn cast<U>(self) -> Slot<'frame, U> {
        debug_assert!(mem::size_of::<T>() >= mem::size_of::<U>());
        debug_assert!(mem::align_of::<T>() >= mem::align_of::<U>());
        Slot {
            // SAFETY: the caller guarantees `T`'s storage is large and aligned
            // enough for a `U`.
            ptr: unsafe { &mut *self.ptr.as_mut_ptr().cast() },
            drop_flag: self.drop_flag,
        }
    }
}

impl<'frame, T> Slot<'frame, Pin<T>> {
    /// Converts this into a slot for an unpinned `T`.
    ///
    /// This is safe, since this `Slot` owns the referenced data, and
    /// `Pin` is explicitly a `repr(transparent)` type.
    ///
    /// Moreover, no actual unpinning is occurring: the referenced data must
    /// be uninitialized, so it cannot have a pinned referent.
    pub fn into_unpinned(self) -> Slot<'frame, T> {
        unsafe { self.cast() }
    }
}

/// Similar to a [`Slot`], but able to drop its contents.
///
/// A `DroppingSlot` wraps a [`Slot`], and will drop its contents if the
/// [`Slot`]'s drop flag is dead at the time of the `DroppingSlot`'s
/// destruction.
///
/// This type has an API similar to [`Slot`]'s, but rather than returning
/// `MoveRef`s, which would own the contents of this slot, we return a `&mut T`
/// and a [`DropFlag`], which the caller can assemble into an
/// appropriately-shaped `MoveRef`. The drop flag will be one decrement away
/// from being dead; callers should make sure to decremement it to trigger
/// destruction.
///
/// `DroppingSlot` is intended to be used with [`DerefMove::deref_move()`],
/// and will usually not be created by `moveit`'s users. However, [`slot!()`]
/// provides `DroppingSlot` support, too. These slots will silently forget their
/// contents if the drop flag is left untouched, rather than crash.
pub struct DroppingSlot<'frame, T> {
    ptr: &'frame mut MaybeUninit<T>,
    drop_flag: DropFlag<'frame>,
}

impl<'frame, T> DroppingSlot<'frame, T> {
    /// Creates a new `DroppingSlot` with the given pointer as its basis.
    ///
    /// To safely construct a `DroppingSlot`, use [`slot!()`].
    ///
    /// # Safety
    ///
    /// `ptr` must not be outlived by any other pointers to its allocation.
    ///
    /// `drop_flag`'s value must be dead, and must be a drop flag governing
    /// the destruction of `ptr`'s storage in an appropriate manner as described
    /// in [`moveit::drop_flag`][crate::moveit::drop_flag].
    pub unsafe fn new_unchecked(
        ptr: &'frame mut MaybeUninit<T>,
        drop_flag: DropFlag<'frame>,
    ) -> Self {
        drop_flag.inc();
        Self { ptr, drop_flag }
    }

    /// Put `val` into this slot, returning a reference to it.
    pub fn put(self, val: T) -> (&'frame mut T, DropFlag<'frame>) {
        ({ self.ptr }.write(val), self.drop_flag)
    }

    /// Pin `val` into this slot, returning a reference to it.
    ///
    /// # Safety
    ///
    /// This function pins the memory this slot wraps, but does not guarantee its
    /// destructor is run; that is the caller's responsibility, by decrementing
    /// the given [`DropFlag`].
    pub unsafe fn pin(self, val: T) -> (Pin<&'frame mut T>, DropFlag<'frame>) {
        // SAFETY: the caller takes on `emplace`'s obligation.
        unsafe { self.emplace(new::of(val)) }
    }

    /// Emplace `new` into this slot, returning a reference to it.
    ///
    /// # Safety
    ///
    /// This function pins the memory this slot wraps, but does not guarantee its
    /// destructor is run; that is the caller's responsibility, by decrementing
    /// the given [`DropFlag`].
    pub unsafe fn emplace<N: New<Output = T>>(
        self,
        new: N,
    ) -> (Pin<&'frame mut T>, DropFlag<'frame>) {
        // SAFETY: the caller takes on `try_emplace`'s obligation.
        match unsafe { self.try_emplace(new) } {
            Ok((x, d)) => (x, d),
            Err(e) => match e {},
        }
    }

    /// Try to emplace `new` into this slot, returning a reference to it.
    ///
    /// # Safety
    ///
    /// This function pins the memory this slot wraps, but does not guarantee its
    /// destructor is run; that is the caller's responsibility, by decrementing
    /// the given [`DropFlag`].
    pub unsafe fn try_emplace<N: TryNew<Output = T>>(
        self,
        new: N,
    ) -> Result<(Pin<&'frame mut T>, DropFlag<'frame>), N::Error> {
        // `new_unchecked` already raised the flag, which leaves it one
        // decrement from dead, as `put` does.
        // SAFETY: the slot's storage is fresh and is never moved.
        unsafe { new.try_new(Pin::new_unchecked(self.ptr)) }?;
        Ok((
            // SAFETY: `try_new` returned `Ok`, so the storage is initialized;
            // it stays put for `'frame`.
            unsafe { Pin::new_unchecked(self.ptr.assume_init_mut()) },
            self.drop_flag,
        ))
    }
}

#[doc(hidden)]
#[allow(missing_docs)]
pub mod __macro {
    use super::*;
    use crate::moveit::drop_flag::QuietFlag;
    pub use core;

    pub struct SlotDropper<T> {
        val: MaybeUninit<T>,
        drop_flag: QuietFlag,
        // Whether a slot has been handed out over `val` since the flag was
        // last replaced. Until then a dead flag means nothing was put.
        armed: bool,
    }

    impl<T> SlotDropper<T> {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self {
                val: MaybeUninit::uninit(),
                drop_flag: QuietFlag::new(),
                armed: false,
            }
        }

        // Safe: a slot handed out earlier is settled first, so each slot gets
        // empty storage and a dead flag.
        pub fn new_unchecked_hygine_hack(&mut self) -> DroppingSlot<'_, T> {
            self.release();
            self.armed = true;
            // SAFETY: `val` is borrowed from `self` for the slot's lifetime,
            // and `release` left the flag dead and `val` empty; the flag
            // governs `val`'s destruction through `release`.
            unsafe { DroppingSlot::new_unchecked(&mut self.val, self.drop_flag.flag()) }
        }

        // Destroys the value a slot was given back with, if any, and resets
        // the flag. A value whose flag was never lowered is leaked.
        fn release(&mut self) {
            let given_back = self.armed && self.drop_flag.flag().is_dead();
            // Disarmed first, so a destructor which unwinds is not run again.
            self.armed = false;
            self.drop_flag = QuietFlag::new();
            if given_back {
                // SAFETY: an armed flag was raised when the slot was handed
                // out, and only the flag `put` or `emplace` returns after
                // initializing `val` can lower it again.
                unsafe { ptr::drop_in_place(self.val.as_mut_ptr()) }
            }
        }
    }

    impl<T> Drop for SlotDropper<T> {
        fn drop(&mut self) {
            self.release();
        }
    }
}

/// Constructs a new [`Slot`].
///
/// Because [`Slot`]s need to own data on the stack, but that data cannot
/// move with the [`Slot`], it must be constructed using this macro. For
/// example:
/// ```
/// autocxx::moveit::slot!(x, y: bool);
/// let x = x.put(5);
/// let y = y.put(false);
/// ```
///
/// This macro is especially useful for passing data into functions that want to
/// emplace a value into the caller.
///
/// The `slot!(#[dropping] x)` syntax can be used to create a [`DroppingSlot`]
/// instead. This should be a comparatively rare operation.
///
/// This macro can also be used without arguments to create a *temporary*
/// [`Slot`]. Such types cannot be assigned to variables but can be used as
/// part of a larger expression:
///
/// ```compile_fail
/// # use autocxx::moveit::Slot;
/// let bad: Slot<i32> = autocxx::moveit::slot!();
/// bad.put(4);  // Borrow check error.
/// ```
///
/// ```
/// # use autocxx::moveit::Slot;
/// fn do_thing(x: Slot<i32>) { /* ... */ }
/// do_thing(autocxx::moveit::slot!())
/// ```
#[macro_export]
#[doc(hidden)]
macro_rules! __moveit_slot {
  // SAFETY (the two `Slot` arms): the storage and its trap are hidden
  // temporaries or hygienic locals nothing else can name, the trap's flag
  // starts dead, and the trap is dropped first, so a leaked `MoveRef` aborts
  // while its storage is still there. No user tokens sit inside the blocks,
  // and the `unsafe_code` lint is not reported for another crate's macro.
  () => {
    unsafe {
      $crate::moveit::slot::Slot::new_unchecked(
        &mut $crate::moveit::slot::__macro::core::mem::MaybeUninit::uninit(),
        $crate::moveit::drop_flag::TrappedFlag::new().flag(),
      )
    }
  };
  (#[dropping]) => {
    $crate::moveit::slot::__macro::SlotDropper::new().new_unchecked_hygine_hack()
  };
  ($($name:ident $(: $ty:ty)?),* $(,)*) => {$(
    let mut uninit = $crate::moveit::slot::__macro::core::mem::MaybeUninit::<
      $crate::moveit::slot!(@tyof $($ty)?)
    >::uninit();let trap = $crate::moveit::drop_flag::TrappedFlag::new();
    let $name = unsafe {
      $crate::moveit::slot::Slot::new_unchecked(&mut uninit, trap.flag())
    };
  )*};
  (#[dropping] $($name:ident $(: $ty:ty)?),* $(,)*) => {$(
    let mut uninit = $crate::moveit::slot::__macro::SlotDropper::<
      $crate::moveit::slot!(@tyof $($ty)?)
    >::new();
    let $name = uninit.new_unchecked_hygine_hack();
  )*};
  (@tyof) => {_};
  (@tyof $ty:ty) => {$ty};
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use crate::moveit::new;
    use crate::moveit::slot;

    /// Counts how often a value is dropped.
    struct CountsDrops<'a>(&'a Cell<usize>);

    impl Drop for CountsDrops<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn a_failed_try_emplace_returns_its_error_and_constructs_nothing() {
        let drops = Cell::new(0);
        {
            slot!(storage: CountsDrops<'_>);
            let outcome = storage.try_emplace(new::try_by(|| Err::<CountsDrops<'_>, _>("no")));
            assert_eq!(outcome.err(), Some("no"));
        }
        assert_eq!(drops.get(), 0);
    }

    #[test]
    fn a_successful_try_emplace_destroys_the_value_once() {
        let drops = Cell::new(0);
        {
            slot!(storage);
            let value = storage
                .try_emplace(new::try_by(|| Ok::<_, &str>(CountsDrops(&drops))))
                .expect("this constructor succeeds");
            assert_eq!(drops.get(), 0);
            drop(value);
        }
        assert_eq!(drops.get(), 1);
    }

    /// The flag `DroppingSlot::emplace` hands back is one decrement from dead,
    /// as `put`'s is, so lowering it once lets the slot destroy its contents.
    #[test]
    fn an_emplaced_dropping_slot_destroys_its_contents_once_the_flag_is_lowered() {
        let drops = Cell::new(0);
        {
            slot!(
                #[dropping]
                storage
            );
            // SAFETY: the flag is lowered below, which hands destruction of
            // the value to the slot.
            let (_, flag) = unsafe { storage.emplace(new::of(CountsDrops(&drops))) };
            assert!(flag.dec_and_check_if_died());
        }
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn a_failed_dropping_slot_try_emplace_destroys_nothing() {
        let drops = Cell::new(0);
        {
            slot!(#[dropping] storage: CountsDrops<'_>);
            // SAFETY: nothing is constructed, so nothing needs destroying.
            let outcome =
                unsafe { storage.try_emplace(new::try_by(|| Err::<CountsDrops<'_>, _>("no"))) };
            assert_eq!(outcome.err(), Some("no"));
        }
        assert_eq!(drops.get(), 0);
    }

    thread_local! {
        static ZST_DROPS: Cell<usize> = const { Cell::new(0) };
    }

    /// Zero-sized, so a destructor run over storage nothing was put into is
    /// observable without reading uninitialized memory.
    struct CountsZstDrops;

    impl Drop for CountsZstDrops {
        fn drop(&mut self) {
            ZST_DROPS.with(|d| d.set(d.get() + 1));
        }
    }

    #[test]
    fn an_unused_slot_dropper_destroys_nothing() {
        ZST_DROPS.with(|d| d.set(0));
        drop(super::__macro::SlotDropper::<CountsZstDrops>::new());
        assert_eq!(ZST_DROPS.with(Cell::get), 0);
    }

    #[test]
    fn a_reused_slot_dropper_destroys_each_released_value_once() {
        let drops = Cell::new(0);
        let mut dropper = super::__macro::SlotDropper::new();
        let (_, flag) = dropper.new_unchecked_hygine_hack().put(CountsDrops(&drops));
        assert!(flag.dec_and_check_if_died());
        let (_, flag) = dropper.new_unchecked_hygine_hack().put(CountsDrops(&drops));
        assert_eq!(drops.get(), 1);
        assert!(flag.dec_and_check_if_died());
        drop(dropper);
        assert_eq!(drops.get(), 2);
    }

    /// Panics the first time a value of it is destroyed.
    struct PanicsOnFirstDrop<'a>(&'a Cell<usize>);

    impl Drop for PanicsOnFirstDrop<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
            assert!(self.0.get() > 1, "the first destruction panics");
        }
    }

    #[test]
    fn a_slot_dropper_destroys_a_value_once_even_when_its_destructor_panics() {
        let drops = Cell::new(0);
        let mut dropper = super::__macro::SlotDropper::new();
        let (_, flag) = dropper
            .new_unchecked_hygine_hack()
            .put(PanicsOnFirstDrop(&drops));
        assert!(flag.dec_and_check_if_died());
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = dropper.new_unchecked_hygine_hack();
        }));
        assert!(outcome.is_err());
        drop(dropper);
        assert_eq!(drops.get(), 1);
    }
}
