// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The closures a `callback!` directive hands C++ through a context
//! pointer, for the scopes in which C++ keeps them after the call. The
//! generated trampolines reach them through these.

use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicUsize, Ordering};

/// A closure C++ owns through a context pointer and frees through the
/// destroy function a `scope = notified` directive names, with a count of
/// the references to it: C++'s own, released by that destroy function, and
/// one for each call running.
///
/// Each call takes a reference before running the closure and releases it
/// after, so a closure which makes C++ destroy the context while it runs -
/// removing itself - keeps its captures until it returns. That relies on
/// C++ never destroying the context while a call is entering, before it has
/// taken its reference: the directive's promise. The counting is `Arc`'s.
#[doc(hidden)]
pub struct SharedClosure<F> {
    references: AtomicUsize,
    closure: F,
}

/// One call's reference to a [`SharedClosure`], released when dropped.
#[doc(hidden)]
pub struct SharedClosureCall<F> {
    shared: *const SharedClosure<F>,
}

impl<F: Send + Sync + 'static> SharedClosure<F> {
    /// Move `closure` to the heap, holding the one reference C++ is given,
    /// and return the context C++ hands back.
    pub fn into_context(closure: F) -> *mut c_void {
        Box::into_raw(Box::new(Self {
            references: AtomicUsize::new(1),
            closure,
        }))
        .cast()
    }

    /// Take a reference for one call.
    ///
    /// # Safety
    ///
    /// `context` is one [`Self::into_context`] returned for this `F`, and
    /// some reference to it is held until this returns: C++'s, which it does
    /// not release while a call is entering.
    #[must_use]
    pub unsafe fn enter(context: *const c_void) -> SharedClosureCall<F> {
        let shared: *const Self = context.cast();
        // SAFETY: the allocation is live while a reference is held, which
        // the caller promises for the duration of this call.
        let previous = unsafe { &(*shared).references }.fetch_add(1, Ordering::Relaxed);
        // As `Arc`: a count past `isize::MAX` could wrap round to a free.
        if previous > isize::MAX as usize {
            std::process::abort();
        }
        SharedClosureCall { shared }
    }

    /// Release the reference C++ holds.
    ///
    /// # Safety
    ///
    /// `context` is one [`Self::into_context`] returned for this `F`, and
    /// C++ releases its reference this once.
    pub unsafe fn release(context: *const c_void) {
        // SAFETY: as the caller promises, C++'s reference is held until now.
        unsafe { release::<F>(context.cast()) }
    }
}

impl<F> SharedClosureCall<F> {
    /// The closure, for as long as this call holds its reference.
    #[must_use]
    pub const fn closure(&self) -> &F {
        // SAFETY: this call's reference keeps the allocation live for as long
        // as `self`, and nothing but the last release takes `&mut` to it.
        unsafe { &(*self.shared).closure }
    }
}

impl<F> Drop for SharedClosureCall<F> {
    fn drop(&mut self) {
        // SAFETY: this call's reference is held until now and released once.
        unsafe { release(self.shared) }
    }
}

/// Release one reference, freeing the closure with the last.
///
/// # Safety
///
/// `shared` is live and the caller holds a reference to it, which it gives
/// up.
unsafe fn release<F>(shared: *const SharedClosure<F>) {
    // SAFETY: the caller's reference keeps the allocation live until the
    // decrement; only the last release reads it afterwards.
    if unsafe { &(*shared).references }.fetch_sub(1, Ordering::Release) != 1 {
        return;
    }
    // Every use made through another reference happens before the free.
    fence(Ordering::Acquire);
    // SAFETY: the last reference: nothing else reaches the allocation, which
    // `into_context` made with `Box::into_raw`.
    drop(unsafe { Box::from_raw(shared.cast_mut()) });
}

/// Move `closure` to the heap for good and return the context C++ hands
/// back, for `scope = forever`: C++ may call it at any time from any thread,
/// and nothing ever frees it.
#[doc(hidden)]
pub fn leak_closure<F: Send + Sync + 'static>(closure: F) -> *mut c_void {
    std::ptr::from_mut::<F>(Box::leak(Box::new(closure))).cast()
}

/// What Rust keeps of a closure passed for a callback a [`callback!`]
/// directive gives `scope = manual`: the only way to free it.
///
/// C++ keeps the callback after the call, and nothing in the declaration
/// says when it is done with it; whoever knows - a matching unregister call,
/// say - frees the closure with [`Self::release`] once C++ can no longer
/// call it. Dropping the handle, or [`Self::leak`], leaves the closure alive
/// for good, which is always sound: a closure freed while C++ might still
/// call it is not.
/// A leak detector reports a closure left so unless C++ still holds its
/// context when the program ends.
///
/// [`callback!`]: crate::callback!
#[must_use = "dropping a CallbackHandle leaks its closure; release it once C++ can no longer call it, or leak it to say so"]
pub struct CallbackHandle {
    closure: *mut c_void,
    free: unsafe fn(*mut c_void),
}

// SAFETY: the closure is `Send`, which `into_context` requires, so it may be
// freed on another thread; nothing reaches it through `&CallbackHandle`.
unsafe impl Send for CallbackHandle {}
// SAFETY: as above, nothing reaches the closure through a shared reference.
unsafe impl Sync for CallbackHandle {}

impl CallbackHandle {
    /// Move `closure` to the heap, and return the context C++ hands back and
    /// the handle which frees it.
    #[doc(hidden)]
    pub fn into_context<F: Send + Sync + 'static>(closure: F) -> (*mut c_void, Self) {
        /// # Safety
        ///
        /// `closure` is the `Box<F>` `into_context` made, freed once.
        unsafe fn free<F>(closure: *mut c_void) {
            // SAFETY: as the caller promises.
            drop(unsafe { Box::from_raw(closure.cast::<F>()) });
        }
        let closure: *mut c_void = Box::into_raw(Box::new(closure)).cast();
        (
            closure,
            Self {
                closure,
                free: free::<F>,
            },
        )
    }

    /// Free the closure.
    ///
    /// # Safety
    ///
    /// C++ will not call the callback again, and every call of it has
    /// returned, on whichever thread it ran: the closure is gone once this
    /// returns. A panic in the closure's destructor unwinds from here.
    pub unsafe fn release(self) {
        // SAFETY: `free` and `closure` came from `into_context`, and `self`
        // is consumed, so this frees it once; the caller promises nothing
        // still calls it.
        unsafe { (self.free)(self.closure) }
    }

    /// Leave the closure alive for the rest of the program, as dropping the
    /// handle does, saying so.
    pub const fn leak(self) {}
}

impl std::fmt::Debug for CallbackHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallbackHandle")
            .field("closure", &self.closure)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::SharedClosure;
    use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
    use std::sync::Arc;

    struct CountsDrops(Arc<AtomicUsize>);

    impl Drop for CountsDrops {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn counted() -> (Arc<AtomicUsize>, impl Fn() -> usize + Send + Sync + 'static) {
        let drops = Arc::new(AtomicUsize::new(0));
        let held = CountsDrops(drops.clone());
        (drops, move || held.0.load(Ordering::SeqCst))
    }

    fn released_once<F: Fn() -> usize + Send + Sync + 'static>(closure: F, drops: &AtomicUsize) {
        let context = SharedClosure::into_context(closure);
        {
            let call = unsafe { SharedClosure::<F>::enter(context) };
            assert_eq!((call.closure())(), 0);
        }
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        unsafe { SharedClosure::<F>::release(context) };
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    fn released_during_a_call<F: Fn() -> usize + Send + Sync + 'static>(
        closure: F,
        drops: &AtomicUsize,
    ) {
        let context = SharedClosure::into_context(closure);
        let call = unsafe { SharedClosure::<F>::enter(context) };
        // C++ destroys the context while the call runs.
        unsafe { SharedClosure::<F>::release(context) };
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!((call.closure())(), 0);
        drop(call);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_handle_frees_on_release_only() {
        // The context stays where the C++ which kept the closure would hold
        // it, so the closure left alive stays reachable.
        static KEPT: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(core::ptr::null_mut());

        let (drops, closure) = counted();
        let (_context, handle) = super::CallbackHandle::into_context(closure);
        unsafe { handle.release() };
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        let (drops, closure) = counted();
        let (context, handle) = super::CallbackHandle::into_context(closure);
        KEPT.store(context, Ordering::SeqCst);
        drop(handle);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn test_release_frees_once() {
        let (drops, closure) = counted();
        released_once(closure, &drops);
    }

    #[test]
    fn test_a_call_outlives_a_release_inside_it() {
        let (drops, closure) = counted();
        released_during_a_call(closure, &drops);
    }
}
