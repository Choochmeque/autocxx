//! Rust subclasses of C++ classes which C++ may call from any thread. See
//! [`CppSubclassSync`].

// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{
    convert::Infallible,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, Weak},
};

use cxx::UniquePtr;

use super::CppSubclassCppPeer;

/// The C++ peer of a subclass declared `sync`.
///
/// Implemented by the code `include_cpp!` generates for a `sync` subclass, and
/// required by [`CppSubclassSync`], so that the `#[subclass]` attribute and
/// the `subclass!` directive cannot disagree about it unnoticed.
///
/// # Safety
///
/// Implementing this asserts that the C++ peer may be used, and destroyed,
/// from any thread: that the superclass tolerates its methods being called
/// from several threads at once. [`CppSubclassCppPeerHolderSync`] is `Send`
/// and `Sync` on that assertion.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "the `include_cpp!` block does not declare the subclass whose C++ peer is `{Self}` `sync`",
    label = "the C++ half of this subclass is not thread-safe",
    note = "a `#[subclass(sync)]` struct needs `sync` in its `subclass!` directive too: `subclass!(\"Superclass\", Subclass, sync)`"
)]
pub unsafe trait CppSubclassCppPeerSync: CppSubclassCppPeer + Sized {
    /// The Rust half of the pair.
    type Subclass: CppSubclassSync<Self>;
}

/// The strong reference a C++-owned or self-owned pair keeps to its Rust half,
/// shared between the constructor, which fills it once the `Arc` exists, and
/// the holder the C++ peer owns.
type OwnerSlot<T> = Arc<Mutex<Option<Arc<T>>>>;

/// Locks a pair's [`OwnerSlot`].
///
/// Nothing panics while the slot is locked: it is only ever filled or emptied.
/// So a poisoned slot means the process is already broken, and C++ has no way
/// to hear about an error from the places this is called, which include C++
/// calling into Rust.
fn lock_owner<T>(owner: &Mutex<Option<Arc<T>>>) -> MutexGuard<'_, Option<Arc<T>>> {
    owner.lock().unwrap_or_else(|_| {
        eprintln!("autocxx: the ownership lock of a sync subclass was poisoned");
        std::process::abort()
    })
}

/// How the C++ half of a `sync` subclass refers to the Rust half.
///
/// The C++ peer owns this in a `rust::Box`. Each virtual method C++ calls
/// upgrades the weak reference, which keeps the Rust object alive for the
/// call even if its last owner drops it on another thread meanwhile. A
/// C++-owned or self-owned pair also keeps a strong reference here, which
/// [`Self::release_ownership`] takes out without C++ writing to the peer.
#[doc(hidden)]
pub struct CppSubclassRustPeerHolderSync<T> {
    weak: Weak<T>,
    owner: OwnerSlot<T>,
}

impl<T> CppSubclassRustPeerHolderSync<T> {
    /// The Rust object, kept alive for as long as the returned `Arc` is.
    ///
    /// `None` while its constructor is still running and once it has been
    /// destroyed.
    ///
    /// # Safety
    ///
    /// Unless the Rust object owns its C++ peer, the returned `Arc` must be
    /// dropped before the C++ peer owning this holder is destroyed: the Rust
    /// object reaches that peer through a pointer which does not keep it
    /// alive.
    #[must_use]
    pub unsafe fn get(&self) -> Option<Arc<T>> {
        self.weak.upgrade()
    }

    /// A holder carrying the strong reference this one's pair keeps, if any,
    /// leaving this one with none.
    ///
    /// # Safety
    ///
    /// Only the C++ peer owning this holder may call this, to give up its
    /// ownership, and it drops the result only once nothing refers to `self`:
    /// dropping it can destroy the Rust object and, with it, that peer.
    #[must_use]
    pub unsafe fn release_ownership(&self) -> Self {
        let released = lock_owner(&self.owner).take();
        Self {
            weak: self.weak.clone(),
            owner: Arc::new(Mutex::new(released)),
        }
    }
}

/// How the Rust half of a `sync` subclass refers to the C++ half: the field
/// `#[subclass(sync)]` adds. Start it as `Default::default()`; the
/// constructors fill it in.
#[doc(hidden)]
pub struct CppSubclassCppPeerHolderSync<CppPeer: CppSubclassCppPeer>(PeerSlot<CppPeer>);

impl<CppPeer: CppSubclassCppPeer> Default for CppSubclassCppPeerHolderSync<CppPeer> {
    fn default() -> Self {
        Self(PeerSlot::Empty)
    }
}

/// Private, so that only the constructors here store a pointer in it.
#[derive(Default)]
enum PeerSlot<CppPeer: CppSubclassCppPeer> {
    #[default]
    Empty,
    Owned(UniquePtr<CppPeer>),
    Unowned(*mut CppPeer),
}

// SAFETY: this is a pointer to the C++ peer, owning or not. Through `&self` it
// yields `&CppPeer` and the raw pointer; through `&mut self`, `Pin<&mut CppPeer>`;
// dropping it may delete the peer. `CppPeer` is a cxx opaque type (every
// `UniquePtrTarget` is), zero-sized in Rust, so these share no Rust-visible
// memory between threads: every read and write of the C++ object happens
// inside C++. That the C++ class tolerates those calls from several threads at
// once, and its destruction on a thread other than the one which made it, is
// what `CppSubclassCppPeerSync`'s unsafe implementation asserts. The
// subclass's own fields are covered separately, by `CppSubclassSync`'s
// `Send + Sync` bound.
unsafe impl<CppPeer: CppSubclassCppPeerSync> Send for CppSubclassCppPeerHolderSync<CppPeer> {}
// SAFETY: as for `Send` above.
unsafe impl<CppPeer: CppSubclassCppPeerSync> Sync for CppSubclassCppPeerHolderSync<CppPeer> {}

impl<CppPeer: CppSubclassCppPeer> CppSubclassCppPeerHolderSync<CppPeer> {
    /// The peer, which C++ never moves. Never null.
    ///
    /// # Panics
    ///
    /// Panics if the peer has not been made yet, which is the case only while
    /// [`CppPeerConstructorSync::make_peer`] runs, or if `make_peer` handed
    /// back a null pointer.
    fn as_ptr(&self) -> *mut CppPeer {
        let ptr = match &self.0 {
            PeerSlot::Empty => panic!(
                "the C++ peer of this sync subclass is used before it exists, from `make_peer`"
            ),
            PeerSlot::Owned(peer) => peer.as_mut_ptr(),
            PeerSlot::Unowned(peer) => *peer,
        };
        assert!(
            !ptr.is_null(),
            "`make_peer` handed back a null C++ peer for this sync subclass"
        );
        ptr
    }

    fn get(&self) -> &CppPeer {
        // SAFETY: the pointer is non-null and came from C++'s allocation of
        // the peer, which lives at least as long as this subclass: the
        // subclass owns it, or C++ owns both. A cxx opaque type is
        // zero-sized, so the reference covers no bytes for anyone to alias.
        unsafe { &*self.as_ptr() }
    }

    fn pin_mut(&mut self) -> Pin<&mut CppPeer> {
        // SAFETY: as in `get`; C++ never moves the peer, so pinning holds.
        unsafe { Pin::new_unchecked(&mut *self.as_ptr()) }
    }

    /// A raw pointer to the peer, for a non-`const` superclass method's
    /// `_super` helper, which C++ calls on it while other threads may hold
    /// references to the same peer. `CppPeer` is a cxx opaque type,
    /// zero-sized and `!Unpin`, so a `Pin<&mut CppPeer>` made from this for
    /// the length of that call covers no bytes; what the C++ method does to
    /// the object concurrently with them is the thread safety
    /// `CppSubclassCppPeerSync` asserts.
    ///
    /// # Panics
    ///
    /// Panics if the peer has not been made yet, which is the case only while
    /// [`CppPeerConstructorSync::make_peer`] runs, or if `make_peer` handed
    /// back a null pointer.
    #[doc(hidden)]
    #[must_use]
    pub fn as_mut_ptr(&self) -> *mut CppPeer {
        self.as_ptr()
    }

    fn set_owned(&mut self, peer: UniquePtr<CppPeer>) {
        self.0 = PeerSlot::Owned(peer);
    }

    fn set_unowned(&mut self, peer: &UniquePtr<CppPeer>) {
        self.0 = PeerSlot::Unowned(peer.as_mut_ptr());
    }
}

/// A trait to be implemented by a `sync` subclass which knows how to
/// construct its C++ peer: the counterpart of
/// [`CppPeerConstructor`](super::CppPeerConstructor).
///
/// autocxx implements this for you when the superclass has a single
/// constructor without parameters which no `throws!` directive names.
///
/// # Safety
///
/// [`Self::make_peer`] and [`Self::try_make_peer`] return the peer which they
/// constructed with `peer_holder`, and no other: the Rust object keeps a
/// pointer to what they return, which only that peer keeps alive.
pub unsafe trait CppPeerConstructorSync<CppPeer: CppSubclassCppPeer>: Sized {
    /// Create the C++ peer, by calling a `new` method on the
    /// `<my subclass name>Cpp` type with `peer_holder` as its first argument.
    ///
    /// This runs before the subclass is shared with anything, so it gets
    /// `&mut self`. C++ cannot call the subclass back until this and the
    /// constructor which called it have returned: such a call aborts the
    /// process.
    fn make_peer(&mut self, peer_holder: CppSubclassRustPeerHolderSync<Self>)
        -> UniquePtr<CppPeer>;

    /// Create the C++ peer, reporting an exception thrown by its constructor
    /// rather than panicking on one. See
    /// [`CppPeerConstructor::try_make_peer`](super::CppPeerConstructor::try_make_peer).
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw. The
    /// default implementation never fails.
    fn try_make_peer(
        &mut self,
        peer_holder: CppSubclassRustPeerHolderSync<Self>,
    ) -> Result<UniquePtr<CppPeer>, crate::Exception> {
        Ok(self.make_peer(peer_holder))
    }
}

/// Builds a `sync` pair: the Rust object in an `Arc`, its C++ peer made by
/// `peer_constructor` before the `Arc` is shared, and the peer handed to
/// `install`, whose result comes back beside the `Arc`. With `cpp_holds_strong`
/// the holder the peer owns also keeps the `Arc` alive.
///
/// If `peer_constructor` fails, `me` is dropped and nothing is left behind.
fn make_sync_pair<S, Peer, Out, E>(
    me: S,
    peer_constructor: impl FnOnce(&mut S, CppSubclassRustPeerHolderSync<S>) -> Result<Peer, E>,
    install: impl FnOnce(&mut S, Peer) -> Out,
    cpp_holds_strong: bool,
) -> Result<(Arc<S>, Out), E> {
    let owner: OwnerSlot<S> = Arc::new(Mutex::new(None));
    let mut built = None;
    let me = Arc::new_cyclic(|weak| {
        let mut me = me;
        let holder = CppSubclassRustPeerHolderSync {
            weak: weak.clone(),
            owner: Arc::clone(&owner),
        };
        built = Some(peer_constructor(&mut me, holder).map(|peer| install(&mut me, peer)));
        me
    });
    let out = built.expect("Arc::new_cyclic calls its closure exactly once")?;
    if cpp_holds_strong {
        *lock_owner(&owner) = Some(Arc::clone(&me));
    }
    Ok((me, out))
}

fn install_owned<S, CppPeer>(me: &mut S, peer: UniquePtr<CppPeer>)
where
    S: CppSubclassSync<CppPeer>,
    CppPeer: CppSubclassCppPeerSync,
{
    me.peer_holder_mut().set_owned(peer);
}

fn install_unowned<S, CppPeer>(me: &mut S, peer: UniquePtr<CppPeer>) -> UniquePtr<CppPeer>
where
    S: CppSubclassSync<CppPeer>,
    CppPeer: CppSubclassCppPeerSync,
{
    me.peer_holder_mut().set_unowned(&peer);
    peer
}

fn infallible<T>(result: Result<T, Infallible>) -> T {
    match result {
        Ok(value) => value,
        Err(never) => match never {},
    }
}

/// A Rust subclass of a C++ type which C++ may call from any thread.
///
/// Declare one with `#[subclass(sync)]` on the struct, or with
/// `subclass!("Superclass", Subclass, sync)` in `include_cpp!` - and the
/// attribute and the directive have to agree. Then:
///
/// * The subclass lives in an [`Arc`] rather than an `Rc<RefCell<..>>`, and
///   has to be `Send + Sync + 'static`: a field such as an `Rc` or a `Cell` is
///   refused where this trait is implemented.
/// * Every virtual method, `const` in C++ or not, takes `&self`. Implement the
///   `<Superclass>_sync_methods` trait, and keep mutable state in atomics or
///   your own `Mutex`. C++ may call several methods at once, on several
///   threads or re-entrantly on one.
/// * A superclass method which is not `const` is reached through its `_super`
///   helper in `<Superclass>_sync_supers`, which also takes `&self`.
/// * The superclass implements `<Superclass>_sync_methods` too, so code
///   generic over that trait takes the C++ type as well, where it implements
///   the plain `<Superclass>_methods`: every virtual method needs a binding of
///   the superclass's own.
///
/// Writing `sync` states that the C++ superclass is safe to call from several
/// threads. autocxx checks nothing about the C++ class, and the statement
/// stands the same under every `safety!` policy, and with none.
///
/// # Handing the object to C++
///
/// * A C++ function taking `const Superclass&` takes `(*obj).as_ref()`, and
///   one taking `const Superclass*` takes that reference as a pointer.
/// * A C++ function taking a `Superclass&` which is not `const` can't take an
///   object in an [`Arc`], which other threads may share. Make it C++-owned:
///   the generated `as_<Superclass>_unique_ptr` turns what
///   [`Self::new_cpp_owned`] returns into a `UniquePtr<Superclass>`, whose
///   `pin_mut()` that function takes. That conversion exists when the
///   superclass's destructor is public and virtual.
///
/// The three ownership modes are those of [`CppSubclass`](super::CppSubclass):
/// [`Self::new_rust_owned`], [`Self::new_cpp_owned`] and
/// [`CppSubclassSyncSelfOwned::new_self_owned`].
///
/// # Limits
///
/// * Do not hand the object to C++ before its constructor has returned: a
///   call into Rust before then aborts the process.
/// * C++ has to stop calling the object before it destroys the C++ peer.
/// * The object, and with it the C++ peer, may be destroyed on whichever
///   thread drops its last reference - one running a virtual method among
///   them.
/// * A panic in a virtual method aborts the process.
/// * A `throws!` directive cannot name a virtual method a subclass overrides.
///
/// # Safety
///
/// [`Self::peer_holder`] and [`Self::peer_holder_mut`] return the same field
/// of `self`, which only the constructors here fill in.
/// [`#[subclass(sync)]`][super::subclass] writes this implementation.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a `sync` subclass",
    label = "the `include_cpp!` block declares this subclass `sync`",
    note = "mark the struct `#[subclass(sync)]` as well"
)]
pub unsafe trait CppSubclassSync<CppPeer: CppSubclassCppPeerSync>:
    CppPeerConstructorSync<CppPeer> + Send + Sync + 'static
{
    /// Return the field which holds the C++ peer object. This is normally
    /// implemented by the [`#[subclass(sync)]`][super::subclass] macro.
    fn peer_holder(&self) -> &CppSubclassCppPeerHolderSync<CppPeer>;

    /// Return the field which holds the C++ peer object. This is normally
    /// implemented by the [`#[subclass(sync)]`][super::subclass] macro.
    fn peer_holder_mut(&mut self) -> &mut CppSubclassCppPeerHolderSync<CppPeer>;

    /// Return a reference to the C++ part of this object pair.
    ///
    /// # Panics
    ///
    /// Panics if called from [`CppPeerConstructorSync::make_peer`], before the
    /// peer exists.
    fn peer(&self) -> &CppPeer {
        self.peer_holder().get()
    }

    /// Return a mutable reference to the C++ part of this object pair.
    ///
    /// Only the constructor sees the subclass by `&mut`; afterwards, reach
    /// non-`const` superclass methods through the `_sync_supers` helpers.
    ///
    /// # Panics
    ///
    /// Panics if called from [`CppPeerConstructorSync::make_peer`], before the
    /// peer exists.
    fn peer_mut(&mut self) -> Pin<&mut CppPeer> {
        self.peer_holder_mut().pin_mut()
    }

    /// Creates a new instance of this subclass, owned by the returned
    /// [`UniquePtr`], which would typically go straight to C++.
    fn new_cpp_owned(me: Self) -> UniquePtr<CppPeer> {
        let (_, peer) = infallible(make_sync_pair(
            me,
            |obj, holder| Ok(obj.make_peer(holder)),
            install_unowned,
            true,
        ));
        peer
    }

    /// As [`CppSubclassSync::new_cpp_owned`], but for a subclass whose peer
    /// constructor can throw - see [`CppPeerConstructorSync::try_make_peer`].
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_cpp_owned(me: Self) -> Result<UniquePtr<CppPeer>, crate::Exception> {
        make_sync_pair(me, Self::try_make_peer, install_unowned, true).map(|(_, peer)| peer)
    }

    /// Creates a new instance of this subclass, owned by Rust: it is deleted,
    /// with its C++ peer, when the last clone of the returned `Arc` goes.
    fn new_rust_owned(me: Self) -> Arc<Self> {
        let (me, ()) = infallible(make_sync_pair(
            me,
            |obj, holder| Ok(obj.make_peer(holder)),
            install_owned,
            false,
        ));
        me
    }

    /// As [`CppSubclassSync::new_rust_owned`], but for a subclass whose peer
    /// constructor can throw - see [`CppPeerConstructorSync::try_make_peer`].
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_rust_owned(me: Self) -> Result<Arc<Self>, crate::Exception> {
        make_sync_pair(me, Self::try_make_peer, install_owned, false).map(|(me, ())| me)
    }
}

/// A `sync` subclass which owns itself until it calls
/// [`Self::delete_self`]: the counterpart of
/// [`CppSubclassSelfOwned`](super::CppSubclassSelfOwned).
pub trait CppSubclassSyncSelfOwned<CppPeer: CppSubclassCppPeerSync>:
    CppSubclassSync<CppPeer>
{
    /// Creates a new instance of this subclass which owns itself. The
    /// returned `Arc` may be dropped without destroying it.
    fn new_self_owned(me: Self) -> Arc<Self> {
        let (me, ()) = infallible(make_sync_pair(
            me,
            |obj, holder| Ok(obj.make_peer(holder)),
            install_owned,
            true,
        ));
        me
    }

    /// As [`CppSubclassSyncSelfOwned::new_self_owned`], but for a subclass
    /// whose peer constructor can throw - see
    /// [`CppPeerConstructorSync::try_make_peer`].
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_self_owned(me: Self) -> Result<Arc<Self>, crate::Exception> {
        make_sync_pair(me, Self::try_make_peer, install_owned, true).map(|(me, ())| me)
    }

    /// Gives up the reference the pair keeps to itself. The object is
    /// destroyed once no `Arc` to it remains, which may be at the end of the
    /// virtual method calling this.
    fn delete_self(&self) {
        self.peer().relinquish_ownership();
    }
}

/// Default constructors for `sync` subclasses which implement `Default`.
pub trait CppSubclassSyncDefault<CppPeer: CppSubclassCppPeerSync>:
    CppSubclassSync<CppPeer> + Default
{
    /// Create a Rust-owned instance of this subclass with default values.
    fn default_rust_owned() -> Arc<Self>;

    /// Create a C++-owned instance of this subclass with default values.
    fn default_cpp_owned() -> UniquePtr<CppPeer>;
}

impl<T, CppPeer> CppSubclassSyncDefault<CppPeer> for T
where
    T: CppSubclassSync<CppPeer> + Default,
    CppPeer: CppSubclassCppPeerSync,
{
    fn default_rust_owned() -> Arc<Self> {
        Self::new_rust_owned(Self::default())
    }

    fn default_cpp_owned() -> UniquePtr<CppPeer> {
        Self::new_cpp_owned(Self::default())
    }
}

/// Default constructors for self-owned `sync` subclasses which implement
/// `Default`.
pub trait CppSubclassSyncSelfOwnedDefault<CppPeer: CppSubclassCppPeerSync>:
    CppSubclassSyncSelfOwned<CppPeer> + Default
{
    /// Create a self-owned instance of this subclass with default values.
    fn default_self_owned() -> Arc<Self>;
}

impl<T, CppPeer> CppSubclassSyncSelfOwnedDefault<CppPeer> for T
where
    T: CppSubclassSyncSelfOwned<CppPeer> + Default,
    CppPeer: CppSubclassCppPeerSync,
{
    fn default_self_owned() -> Arc<Self> {
        Self::new_self_owned(Self::default())
    }
}

#[cfg(test)]
mod tests {
    //! The ownership logic, with a stand-in for the C++ peer: a Rust box
    //! which owns the holder, as the peer's `rust::Box` field does.

    use std::{
        ptr::NonNull,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Barrier,
        },
    };

    use super::{make_sync_pair, CppSubclassRustPeerHolderSync};

    /// Stands in for the C++ peer.
    struct Peer(CppSubclassRustPeerHolderSync<Sub>);

    impl Peer {
        /// What a virtual method's trampoline does.
        fn call(&self) -> usize {
            // SAFETY: the `Arc` is dropped before this returns.
            unsafe { self.0.get() }
                .map_or(usize::MAX, |me| me.calls.fetch_add(1, Ordering::Relaxed))
        }

        /// What `really_remove_ownership` does: the released holder is
        /// dropped by its caller.
        fn release(&self) -> CppSubclassRustPeerHolderSync<Sub> {
            // SAFETY: this stands in for the peer giving up its ownership.
            unsafe { self.0.release_ownership() }
        }
    }

    /// A peer the subclass owns, through a raw pointer as `UniquePtr` does:
    /// moving a `Box` would invalidate the pointers taken from it.
    struct OwnedPeer(NonNull<Peer>);

    // SAFETY: `OwnedPeer` owns a `Peer`, which is `Send + Sync`.
    unsafe impl Send for OwnedPeer {}
    // SAFETY: as for `Send`.
    unsafe impl Sync for OwnedPeer {}

    impl OwnedPeer {
        fn get(&self) -> &Peer {
            // SAFETY: the pointer came from `Box::leak` and is freed only
            // when `self` is dropped.
            unsafe { self.0.as_ref() }
        }
    }

    impl Drop for OwnedPeer {
        fn drop(&mut self) {
            // SAFETY: the pointer came from `Box::leak`, and this frees it once.
            drop(unsafe { Box::from_raw(self.0.as_ptr()) });
        }
    }

    struct Sub {
        calls: AtomicUsize,
        drops: Arc<AtomicUsize>,
        /// A peer the subclass owns, for the Rust-owned and self-owned modes.
        peer: Option<OwnedPeer>,
        upgrade_during_construction: Option<bool>,
    }

    impl Drop for Sub {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn sub(drops: &Arc<AtomicUsize>) -> Sub {
        Sub {
            calls: AtomicUsize::new(0),
            drops: Arc::clone(drops),
            peer: None,
            upgrade_during_construction: None,
        }
    }

    fn construct(
        me: &mut Sub,
        holder: CppSubclassRustPeerHolderSync<Sub>,
    ) -> Result<Box<Peer>, &'static str> {
        // SAFETY: the `Arc`, if any, is dropped at once.
        me.upgrade_during_construction = Some(unsafe { holder.get() }.is_some());
        Ok(Box::new(Peer(holder)))
    }

    fn keep(me: &mut Sub, peer: Box<Peer>) -> *const Peer {
        let ptr = NonNull::from(Box::leak(peer));
        me.peer = Some(OwnedPeer(ptr));
        ptr.as_ptr()
    }

    #[test]
    fn rust_owned_dies_with_its_last_arc() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (me, _) = make_sync_pair(sub(&drops), construct, keep, false).expect("built");
        assert_eq!(me.upgrade_during_construction, Some(false));
        let peer = me.peer.as_ref().expect("peer installed").get();
        assert_eq!(peer.call(), 0);
        assert_eq!(peer.call(), 1);
        drop(me);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_failed_constructor_leaves_nothing() {
        let drops = Arc::new(AtomicUsize::new(0));
        let failed = make_sync_pair(
            sub(&drops),
            |_, _| Err::<Box<Peer>, _>("thrown"),
            keep,
            true,
        );
        assert!(matches!(failed, Err("thrown")));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn self_owned_lives_until_released() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (me, peer) = make_sync_pair(sub(&drops), construct, keep, true).expect("built");
        drop(me);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        // SAFETY: the subclass owns the peer and is alive until `released`
        // is dropped below.
        let peer = unsafe { &*peer };
        assert_eq!(peer.call(), 0);
        let released = peer.release();
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        // Releasing twice finds nothing the second time.
        drop(peer.release());
        drop(released);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn cpp_owned_dies_with_its_peer() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (me, peer) =
            make_sync_pair(sub(&drops), construct, |_, peer| peer, true).expect("built");
        drop(me);
        assert_eq!(peer.call(), 0);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        drop(peer);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_call_in_flight_keeps_the_object_alive() {
        let drops = Arc::new(AtomicUsize::new(0));
        let (me, peer) =
            make_sync_pair(sub(&drops), construct, |_, peer| peer, false).expect("built");
        // SAFETY: `Peer` holds no pointer for the Rust object to outlive.
        let in_flight = unsafe { peer.0.get() }.expect("alive");
        drop(me);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        drop(in_flight);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert_eq!(peer.call(), usize::MAX);
    }

    #[test]
    fn calls_and_release_race_from_many_threads() {
        const THREADS: usize = 4;
        const CALLS: usize = 50;
        let drops = Arc::new(AtomicUsize::new(0));
        let (me, peer) =
            make_sync_pair(sub(&drops), construct, |_, peer| peer, true).expect("built");
        let peer = Arc::new(*peer);
        let start = Arc::new(Barrier::new(THREADS + 1));
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                let peer = Arc::clone(&peer);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    for _ in 0..CALLS {
                        peer.call();
                    }
                    peer.release()
                })
            })
            .collect();
        start.wait();
        let released: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("worker panicked"))
            .collect();
        assert_eq!(me.calls.load(Ordering::Relaxed), THREADS * CALLS);
        drop(released);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        drop(me);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }
}
