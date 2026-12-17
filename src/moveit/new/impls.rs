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

//! Trivial impls for `std` types.

use core::mem;
use core::mem::MaybeUninit;
use core::pin::Pin;

use crate::moveit::move_ref::MoveRef;
use crate::moveit::new::CopyNew;
use crate::moveit::new::MoveNew;
use crate::moveit::new::Swap;

macro_rules! trivial_move {
  ($($ty:ty $(where [$($targs:tt)*])?),* $(,)?) => {$(
    // Bitwise moves and swaps would move a pinned value, so they are only
    // offered where pinning promises nothing.
    unsafe impl<$($($targs)*)?> MoveNew for $ty where Self: Unpin {
      unsafe fn move_new(
        src: Pin<MoveRef<Self>>,
        this: Pin<&mut MaybeUninit<Self>>,
      ) {
        // SAFETY: the value is moved bitwise; `move_new`'s caller treats
        // `src` as destroyed.
        let src = unsafe { Pin::into_inner_unchecked(src) };
        // SAFETY: `this` is uninitialized, so there is nothing pinned in it.
        let this = unsafe { Pin::into_inner_unchecked(this) };
        this.write(MoveRef::into_inner(src));
      }
    }

    impl<$($($targs)*)?> Swap for $ty where Self: Unpin {
      fn swap_with(self: Pin<&mut Self>, that: Pin<&mut Self>) {
        unsafe {
          let zelf = Pin::into_inner_unchecked(self);
          let that = Pin::into_inner_unchecked(that);
          mem::swap(zelf, that);
        }
      }
    }
  )*}
}

macro_rules! trivial_copy {
  ($($ty:ty $(where [$($targs:tt)*])?),* $(,)?) => {$(
    // Bitwise moves and swaps would move a pinned value, so they are only
    // offered where pinning promises nothing.
    unsafe impl<$($($targs)*)?> MoveNew for $ty where Self: Unpin {
      unsafe fn move_new(
        src: Pin<MoveRef<Self>>,
        this: Pin<&mut MaybeUninit<Self>>,
      ) {
        // SAFETY: the value is moved bitwise; `move_new`'s caller treats
        // `src` as destroyed.
        let src = unsafe { Pin::into_inner_unchecked(src) };
        // SAFETY: `this` is uninitialized, so there is nothing pinned in it.
        let this = unsafe { Pin::into_inner_unchecked(this) };
        this.write(MoveRef::into_inner(src));
      }
    }

    impl<$($($targs)*)?> Swap for $ty where Self: Unpin {
      fn swap_with(self: Pin<&mut Self>, that: Pin<&mut Self>) {
        unsafe {
          let zelf = Pin::into_inner_unchecked(self);
          let that = Pin::into_inner_unchecked(that);
          mem::swap(zelf, that);
        }
      }
    }

    unsafe impl<$($($targs)*)?> CopyNew for $ty where Self: Clone {
      unsafe fn copy_new(
        src: &Self,
        this: Pin<&mut MaybeUninit<Self>>,
      ) {
        // SAFETY: `this` is uninitialized, so there is nothing pinned in it.
        let this = unsafe { Pin::into_inner_unchecked(this) };
        this.write(src.clone());
      }
    }
  )*}
}

trivial_move! {
  &mut T where [T: ?Sized],

  core::sync::atomic::AtomicI8,
  core::sync::atomic::AtomicI16,
  core::sync::atomic::AtomicI32,
  core::sync::atomic::AtomicI64,
  core::sync::atomic::AtomicIsize,
  core::sync::atomic::AtomicU8,
  core::sync::atomic::AtomicU16,
  core::sync::atomic::AtomicU32,
  core::sync::atomic::AtomicU64,
  core::sync::atomic::AtomicUsize,
  core::sync::atomic::AtomicPtr<T> where [T],
}

trivial_copy! {
  (), char, bool,
  i8, i16, i32, i64, i128, isize,
  u8, u16, u32, u64, u128, usize,

  &T where [T: ?Sized],
  *const T where [T: ?Sized],
  *mut T where [T: ?Sized],

  core::alloc::Layout,

  core::cell::UnsafeCell<T> where [T],
  core::cell::Cell<T> where [T],
  core::cell::RefCell<T> where [T],
  core::cell::Ref<'_, T> where [T],
  core::cell::RefMut<'_, T> where [T],

  core::marker::PhantomData<T> where [T: ?Sized],

  core::mem::Discriminant<T> where [T],
  core::mem::ManuallyDrop<T> where [T],
  core::mem::MaybeUninit<T> where [T],

  core::num::NonZeroI8,
  core::num::NonZeroI16,
  core::num::NonZeroI32,
  core::num::NonZeroI64,
  core::num::NonZeroI128,
  core::num::NonZeroIsize,
  core::num::NonZeroU8,
  core::num::NonZeroU16,
  core::num::NonZeroU32,
  core::num::NonZeroU64,
  core::num::NonZeroU128,
  core::num::NonZeroUsize,
  core::num::Wrapping<T> where [T],

  core::option::Option<T> where [T],

  core::pin::Pin<T> where [T],
  core::ptr::NonNull<T> where [T],

  core::result::Result<T, E> where [T, E],

  core::time::Duration,
}

trivial_copy! {
  std::boxed::Box<T> where [T],

  std::collections::binary_heap::BinaryHeap<T> where [T],
  std::collections::btree_map::BTreeMap<K, V> where [K, V],
  std::collections::btree_set::BTreeSet<T> where [T],
  std::collections::linked_list::LinkedList<T> where [T],
  std::collections::vec_deque::VecDeque<T> where [T],

  std::rc::Rc<T> where [T],
  std::rc::Weak<T> where [T],
  std::sync::Arc<T> where [T],
  std::sync::Weak<T> where [T],

  std::string::String,
  std::vec::Vec<T> where [T],
}

// `PhantomPinned` is not `Unpin`, but it has no bytes, so moving or swapping
// it moves nothing.
unsafe impl MoveNew for core::marker::PhantomPinned {
    unsafe fn move_new(_src: Pin<MoveRef<Self>>, this: Pin<&mut MaybeUninit<Self>>) {
        // SAFETY: nothing is moved, and writing a zero-sized value touches no
        // memory.
        unsafe { this.get_unchecked_mut() }.write(Self);
    }
}

impl Swap for core::marker::PhantomPinned {
    fn swap_with(self: Pin<&mut Self>, _that: Pin<&mut Self>) {}
}

unsafe impl CopyNew for core::marker::PhantomPinned {
    unsafe fn copy_new(_src: &Self, this: Pin<&mut MaybeUninit<Self>>) {
        // SAFETY: as in `move_new`.
        unsafe { this.get_unchecked_mut() }.write(Self);
    }
}
