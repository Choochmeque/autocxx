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

use core::mem;
use core::mem::MaybeUninit;
use core::pin::Pin;

use crate::moveit::move_ref::AsMove;
use crate::moveit::move_ref::MoveRef;
use crate::moveit::new;
use crate::moveit::new::DropOnUnwind;
use crate::moveit::new::New;
use crate::moveit::slot;

/// A move constructible type: a destination-aware `Clone` that destroys the
/// moved-from value.
///
/// # Safety
///
/// After [`MoveNew::move_new()`] is called:
/// - `src` should be treated as having been destroyed.
/// - `this` must have been initialized.
///
/// If [`MoveNew::move_new()`] unwinds, it must leave `this` uninitialized.
///
/// The implementations for `std` types move bitwise, so they exist only for
/// [`Unpin`] types; moving a pinned value bitwise would break its pin:
/// ```
/// fn movable<T: autocxx::moveit::MoveNew>() {}
/// movable::<Option<i32>>();
/// ```
/// ```compile_fail,E0277
/// fn movable<T: autocxx::moveit::MoveNew>() {}
/// movable::<Option<std::marker::PhantomPinned>>();
/// ```
pub unsafe trait MoveNew: Sized {
    /// Move-construct `src` into `this`, effectively re-pinning it at a new
    /// location.
    ///
    /// # Safety
    ///
    /// The same safety requirements of [`New::new()`] apply, but, in addition,
    /// `*src` must not be used after this function is called, because it has
    /// effectively been destroyed.
    unsafe fn move_new(src: Pin<MoveRef<Self>>, this: Pin<&mut MaybeUninit<Self>>);
}

/// Returns a [`New`] that forwards to [`MoveNew`].
///
/// ```
/// # use autocxx::moveit::{MoveRef, moveit, new};
/// let foo = Box::new(42);
/// moveit! {
///   let bar = &move foo;
///   let baz = new::mov(bar);
/// }
/// ```
#[inline]
pub fn mov<P>(ptr: P) -> impl New<Output = P::Target>
where
    P: AsMove,
    P::Target: MoveNew,
{
    // SAFETY: `move_new` initializes the place, and if releasing the
    // source's storage then unwinds, the guard destroys the moved value again.
    unsafe {
        new::by_raw(move |this| {
            let place: *mut MaybeUninit<P::Target> = this.get_unchecked_mut();
            let guard;
            {
                slot!(
                    #[dropping]
                    storage
                );
                MoveNew::move_new(ptr.as_move(storage), Pin::new_unchecked(&mut *place));
                guard = DropOnUnwind(place.cast::<P::Target>());
            }
            mem::forget(guard);
        })
    }
}
