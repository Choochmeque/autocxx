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
use core::ops::Deref;
use core::pin::Pin;

use crate::moveit::new;
use crate::moveit::new::DropOnUnwind;
use crate::moveit::new::New;

/// A copy constructible type: a destination-aware `Clone`.
///
/// # Safety
///
/// After [`CopyNew::copy_new()`] is called:
/// - `this` must have been initialized.
///
/// If [`CopyNew::copy_new()`] unwinds, it must leave `this` uninitialized.
pub unsafe trait CopyNew: Sized {
    /// Copy-construct `src` into `this`, effectively re-pinning it at a new
    /// location.
    ///
    /// # Safety
    ///
    /// The same safety requirements of [`New::new()`] apply.
    unsafe fn copy_new(src: &Self, this: Pin<&mut MaybeUninit<Self>>);
}

/// Returns a new `New` that uses a copy constructor.
#[inline]
pub fn copy<P>(ptr: P) -> impl New<Output = P::Target>
where
    P: Deref,
    P::Target: CopyNew,
{
    // SAFETY: `copy_new` initializes the place, and if dropping `ptr` then
    // unwinds, the guard destroys the copy again.
    unsafe {
        new::by_raw(move |this| {
            let place: *mut MaybeUninit<P::Target> = this.get_unchecked_mut();
            CopyNew::copy_new(&*ptr, Pin::new_unchecked(&mut *place));
            let guard = DropOnUnwind(place.cast::<P::Target>());

            // Because `*ptr` is still intact, we can drop it normally.
            mem::drop(ptr);
            mem::forget(guard);
        })
    }
}
