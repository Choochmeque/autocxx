//! Module to make Rust subclasses of C++ classes. See [`CppSubclass`]
//! for details.

// Copyright 2021 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{
    cell::RefCell,
    convert::Infallible,
    pin::Pin,
    rc::{Rc, Weak},
};

use cxx::{memory::UniquePtrTarget, UniquePtr};

mod sync;

pub use sync::{
    CppPeerConstructorSync, CppSubclassCppPeerHolderSync, CppSubclassCppPeerSync,
    CppSubclassRustPeerHolderSync, CppSubclassSync, CppSubclassSyncDefault,
    CppSubclassSyncSelfOwned, CppSubclassSyncSelfOwnedDefault,
};

/// Declare a Rust subclass of a C++ class.
/// You can use this in two ways:
/// * As an attribute macro on a struct which is to be a subclass.
///   In this case, you must specify the superclass as described below.
///   For instance,
///   ```nocompile
///   # use autocxx_macro::subclass as subclass;
///   #[subclass(superclass("MyCppSuperclass"))]
///   struct Bar {};
///   ```
/// * as a directive within the [`crate::include_cpp`] macro, in which case you
///   must provide two arguments of the superclass and then the
///   subclass:
///   ```
///   # use autocxx_macro::include_cpp_impl as include_cpp;
///   include_cpp!(
///   #   parse_only!()
///       #include "input.h"
///       subclass!("MyCppSuperclass",Bar)
///       safety!(unsafe)
///   );
///   struct Bar {
///     // ...
///   }
///   ```
///   In this latter case, you'll need to implement the trait
///   [`CppSubclass`] for the struct, so it's
///   generally easier to use the former option.
///
/// See [`CppSubclass`] for information about the
/// multiple steps you need to take to be able to make Rust
/// subclasses of a C++ class.
///
/// A subclass which C++ may call from any thread takes `sync` in both
/// places, `#[subclass(superclass("MyCppSuperclass"), sync)]` and
/// `subclass!("MyCppSuperclass", Bar, sync)`: see [`CppSubclassSync`].
pub use autocxx_macro::subclass;

/// Deprecated - use [`subclass`] instead.
#[deprecated]
pub use autocxx_macro::subclass as is_subclass;

/// A prelude containing all the traits and macros required to create
/// Rust subclasses of C++ classes. It's recommended that you:
///
/// ```rust
/// use autocxx::subclass::prelude::*;
/// ```
pub mod prelude {
    pub use super::{
        is_subclass, subclass, CppPeerConstructor, CppPeerConstructorSync, CppSubclass,
        CppSubclassDefault, CppSubclassRustPeerHolder, CppSubclassRustPeerHolderSync,
        CppSubclassSelfOwned, CppSubclassSelfOwnedDefault, CppSubclassSync, CppSubclassSyncDefault,
        CppSubclassSyncSelfOwned, CppSubclassSyncSelfOwnedDefault,
    };
}

/// A trait representing the C++ side of a Rust/C++ subclass pair.
#[doc(hidden)]
pub trait CppSubclassCppPeer: UniquePtrTarget {
    fn relinquish_ownership(&self);
}

/// A type used for how the C++ side of a Rust/C++ subclass pair refers to
/// the Rust side.
#[doc(hidden)]
pub enum CppSubclassRustPeerHolder<T> {
    Owned(Rc<RefCell<T>>),
    Unowned(Weak<RefCell<T>>),
}

impl<T> CppSubclassRustPeerHolder<T> {
    #[must_use]
    pub fn get(&self) -> Option<Rc<RefCell<T>>> {
        match self {
            Self::Owned(strong) => Some(strong.clone()),
            Self::Unowned(weak) => weak.upgrade(),
        }
    }
    /// The non-owning form of this holder, leaving `self` - and so the strong
    /// reference, where this is the owning form - alone.
    ///
    /// Releasing that reference is the caller's business, and the caller is
    /// the C++ peer, which owns this holder in a `rust::Box` field its own
    /// virtual methods dereference. So it installs what this returns before
    /// releasing the holder it replaced, and does nothing afterwards:
    /// releasing the last strong reference runs the subclass's `Drop`, which
    /// can call back into a virtual method - which is why the field may not be
    /// moved-from across it - and destroys whatever the subclass owns,
    /// including the peer itself where the pair is self-owned. See
    /// `CppCodeGenerator::generate_subclass`.
    #[must_use]
    pub fn unowned(&self) -> Self {
        match self {
            Self::Owned(strong) => Self::Unowned(Rc::downgrade(strong)),
            Self::Unowned(weak) => Self::Unowned(weak.clone()),
        }
    }
}

/// A type showing how the Rust side of a Rust/C++ subclass pair refers to
/// the C++ side.
#[doc(hidden)]
#[derive(Default)]
pub enum CppSubclassCppPeerHolder<CppPeer: CppSubclassCppPeer> {
    #[default]
    Empty,
    Owned(Box<UniquePtr<CppPeer>>),
    Unowned(*mut CppPeer),
}

impl<CppPeer: CppSubclassCppPeer> CppSubclassCppPeerHolder<CppPeer> {
    fn pin_mut(&mut self) -> Pin<&mut CppPeer> {
        match self {
            Self::Empty => panic!("Peer not set up"),
            Self::Owned(peer) => peer.pin_mut(),
            Self::Unowned(peer) => unsafe {
                // Safety: guaranteed safe because this is a pointer to a C++ object,
                // and C++ never moves things in memory.
                Pin::new_unchecked(peer.as_mut().unwrap())
            },
        }
    }
    fn get(&self) -> &CppPeer {
        match self {
            Self::Empty => panic!("Peer not set up"),
            Self::Owned(peer) => peer.as_ref(),
            // Safety: guaranteed safe because this is a pointer to a C++ object,
            // and C++ never moves things in memory.
            Self::Unowned(peer) => unsafe { peer.as_ref().unwrap() },
        }
    }
    fn set_owned(&mut self, peer: UniquePtr<CppPeer>) {
        *self = Self::Owned(Box::new(peer));
    }
    fn set_unowned(&mut self, peer: &mut UniquePtr<CppPeer>) {
        // Safety: guaranteed safe because this is a pointer to a C++ object,
        // and C++ never moves things in memory.
        *self = Self::Unowned(unsafe {
            std::pin::Pin::<&mut CppPeer>::into_inner_unchecked(peer.pin_mut())
        });
    }
}

/// The body of both [`CppSubclass::new_rust_owned`] and its fallible
/// counterpart, and of the self-owned pair.
///
/// If `peer_constructor` fails, `me` and the peer holder are dropped and
/// nothing is left behind: the holder's own strong or weak reference goes away
/// with the `rust::Box` C++ destroyed while unwinding, and the `Rc` here is the
/// last one.
fn make_owning_peer<CppPeer, PeerConstructor, Subclass, PeerBoxer, E>(
    me: Subclass,
    peer_constructor: PeerConstructor,
    peer_boxer: PeerBoxer,
) -> Result<Rc<RefCell<Subclass>>, E>
where
    CppPeer: CppSubclassCppPeer,
    Subclass: CppSubclass<CppPeer>,
    PeerConstructor:
        FnOnce(&mut Subclass, CppSubclassRustPeerHolder<Subclass>) -> Result<UniquePtr<CppPeer>, E>,
    PeerBoxer: FnOnce(Rc<RefCell<Subclass>>) -> CppSubclassRustPeerHolder<Subclass>,
{
    let me = Rc::new(RefCell::new(me));
    let holder = peer_boxer(me.clone());
    let cpp_side = peer_constructor(&mut me.as_ref().borrow_mut(), holder)?;
    me.as_ref()
        .borrow_mut()
        .peer_holder_mut()
        .set_owned(cpp_side);
    Ok(me)
}

/// The body of both [`CppSubclass::new_cpp_owned`] and its fallible
/// counterpart.
fn make_cpp_owned_peer<CppPeer, PeerConstructor, Subclass, E>(
    me: Subclass,
    peer_constructor: PeerConstructor,
) -> Result<UniquePtr<CppPeer>, E>
where
    CppPeer: CppSubclassCppPeer,
    Subclass: CppSubclass<CppPeer>,
    PeerConstructor:
        FnOnce(&mut Subclass, CppSubclassRustPeerHolder<Subclass>) -> Result<UniquePtr<CppPeer>, E>,
{
    let me = Rc::new(RefCell::new(me));
    let holder = CppSubclassRustPeerHolder::Owned(me.clone());
    let mut borrowed = me.as_ref().borrow_mut();
    let mut cpp_side = peer_constructor(&mut borrowed, holder)?;
    borrowed.peer_holder_mut().set_unowned(&mut cpp_side);
    Ok(cpp_side)
}

/// A trait to be implemented by a subclass which knows how to construct its C++
/// peer object.
///
/// Specifically, the implementation here will arrange to call one or other of
/// the `new` methods to be found on the peer type. If the C++ superclass has a
/// single trivial constructor, then this is implemented automatically for you.
/// If there are multiple constructors, or a single constructor which takes
/// parameters, or the peer's constructor is named by a `throws!` directive,
/// you'll need to implement this trait for your subclass in order to call the
/// correct constructor.
pub trait CppPeerConstructor<CppPeer: CppSubclassCppPeer>: Sized {
    /// Create the C++ peer. This method will be automatically generated
    /// for you *except* in cases where the superclass has multiple constructors,
    /// its only constructor takes parameters, or the peer's constructor is named
    /// by a `throws!` directive - a fallible constructor hands back a `Result`,
    /// which is not what this returns, so it is [`Self::try_make_peer`] which
    /// calls it. In such a case you'll need to
    /// implement this by calling a `new` method on the `<my subclass name>Cpp`
    /// type, passing `peer_holder` as the first argument.
    ///
    /// A peer's `new` hands back the [`UniquePtr`] itself, unlike most
    /// constructors autocxx generates, which hand back a
    /// [`moveit::new::New`][crate::moveit::new::New] for the caller to place
    /// where it likes. Only C++
    /// can allocate a peer: the peer class is one autocxx writes for itself
    /// after `bindgen` has run, so nothing ever measured it, and its Rust side
    /// is `cxx`'s zero-sized opaque type. So the body is just the call.
    fn make_peer(&mut self, peer_holder: CppSubclassRustPeerHolder<Self>) -> UniquePtr<CppPeer>;

    /// Create the C++ peer, reporting an exception thrown by its constructor
    /// rather than panicking on one.
    ///
    /// Override this when the peer's constructor is named by a `throws!`
    /// directive - which it must be if the C++ superclass's constructor can
    /// throw, since otherwise the exception reaches an `extern "C"` boundary
    /// and terminates the process. A peer constructor so named hands back a
    /// `Result` rather than the pointer itself, so the implementation reads:
    ///
    /// ```ignore
    /// fn try_make_peer(
    ///     &mut self,
    ///     peer_holder: CppSubclassRustPeerHolder<Self>,
    /// ) -> Result<UniquePtr<MySubclassCpp>, autocxx::Exception> {
    ///     MySubclassCpp::new(peer_holder, self.arg)
    /// }
    /// ```
    ///
    /// `make_peer` is still required, because the infallible constructors are
    /// defined in terms of it; write it as `self.try_make_peer(peer_holder)`
    /// followed by whatever this subclass should do about an exception, which
    /// is usually to panic. Callers who need the exception itself use
    /// [`CppSubclass::try_new_rust_owned`] and its siblings.
    ///
    /// A designation also withholds the implementation autocxx would otherwise
    /// have written for a superclass with a single no-argument constructor, so
    /// this pair is the implementation whatever the superclass looks like.
    ///
    /// The default implementation is for the overwhelming majority of
    /// subclasses, whose peer constructor cannot fail.
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw. The
    /// default implementation never fails.
    fn try_make_peer(
        &mut self,
        peer_holder: CppSubclassRustPeerHolder<Self>,
    ) -> Result<UniquePtr<CppPeer>, crate::Exception> {
        Ok(self.make_peer(peer_holder))
    }
}

/// A subclass of a C++ type.
///
/// To create a Rust subclass of a C++ class, you must do these things:
/// * Create a `struct` to act as your subclass, and add the [`#[subclass]`][subclass]
///   attribute. This adds a field to your struct for autocxx record-keeping. You can
///   instead choose to implement [`CppSubclass`] a different way, in which case
///   you must provide the [`macro@crate::subclass`] inside your [`crate::include_cpp`]
///   macro. (`autocxx` will do the required codegen for your subclass
///   whether it discovers a [`macro@crate::subclass`] directive inside your
///   [`crate::include_cpp`], or elsewhere used as an attribute macro,
///   or both.)
/// * Use the [`CppSubclass`] trait, and instantiate the subclass using
///   [`CppSubclass::new_rust_owned`] or [`CppSubclass::new_cpp_owned`]
///   constructors. (You can use [`CppSubclassSelfOwned`] if you need that
///   instead; also, see [`CppSubclassSelfOwnedDefault`] and [`CppSubclassDefault`]
///   to arrange for easier constructors to exist.
/// * You _may_ need to implement [`CppPeerConstructor`] for your subclass,
///   but only if autocxx determines that there are multiple possible superclass
///   constructors so you need to call one explicitly (or if there's a single
///   non-trivial superclass constructor.) autocxx will implement this trait
///   for you if there's no ambiguity and FFI functions are safe to call due to
///   `autocxx::safety!` being used.
///
/// # How to access your Rust structure from outside
///
/// Use [`CppSubclass::new_rust_owned`] then use [`std::cell::RefCell::borrow`]
/// or [`std::cell::RefCell::borrow_mut`] to obtain the underlying Rust struct.
///
/// # How to call C++ methods on the subclass
///
/// Do the same. You should find that your subclass struct `impl`s all the
/// C++ methods belonging to the superclass.
///
/// # How to implement virtual methods
///
/// Simply add an `impl` for the `struct`, implementing the relevant method.
/// The C++ virtual function call will be redirected to your Rust implementation.
///
/// # How _not_ to implement virtual methods
///
/// If you don't want to implement a virtual method, don't: the superclass
/// method will be called instead. Naturally, you must implement any pure virtual
/// methods.
///
/// # How it works
///
/// This actually consists of two objects: this object itself and a C++-side
/// peer. The ownership relationship between those two things can work in three
/// different ways:
/// 1. Neither object is owned by Rust. The C++ peer is owned by a C++
///    [`UniquePtr`] held elsewhere in C++. That C++ peer then owns
///    this Rust-side object via a strong [`Rc`] reference. This is the
///    ownership relationship set up by [`CppSubclass::new_cpp_owned`].
/// 2. The object pair is owned by Rust. Specifically, by a strong
///    [`Rc`] reference to this Rust-side object. In turn, the Rust-side object
///    owns the C++-side peer via a [`UniquePtr`]. This is what's set up by
///    [`CppSubclass::new_rust_owned`]. The C++-side peer _does not_ own the Rust
///    object; it just has a weak pointer. (Otherwise we'd get a reference
///    loop and nothing would ever be freed.)
/// 3. The object pair is self-owned and will stay around forever until
///    [`CppSubclassSelfOwned::delete_self`] is called. In this case there's a strong reference
///    from the C++ to the Rust and from the Rust to the C++. This is useful
///    for cases where the subclass is listening for events, and needs to
///    stick around until a particular event occurs then delete itself.
///
/// # Limitations
///
/// * *Re-entrancy*. The main thing to look out for is re-entrancy. If a
///   (non-const) virtual method is called on your type, which then causes you
///   to call back into C++, which results in a _second_ call into a (non-const)
///   virtual method, we will try to create two mutable references to your
///   subclass which isn't allowed in Rust and will therefore panic.
///
///   A future version of autocxx may provide the option of treating all
///   non-const methods (in C++) as const methods on the Rust side, which will
///   give the option of using interior mutability ([`std::cell::RefCell`])
///   for you to safely handle this situation, whilst remaining compatible
///   with existing C++ interfaces. If you need this, indicate support on
///   [this issue](https://github.com/google/autocxx/issues/622).
///
/// * *Thread safety*. The subclass object is not thread-safe and shouldn't
///   be passed to different threads in C++. Declare the subclass `sync` to
///   get one which is: see [`CppSubclassSync`]. The same goes for the
///   re-entrancy above.
///
/// * *Protected methods.* We don't do anything clever here - they're public.
///
/// * *Inherited virtual methods*. A pure virtual method the superclass
///   inherits and leaves unimplemented is part of the trait, and a subclass
///   whose hierarchy makes that impossible is refused with the reason. Any
///   other inherited virtual method is left to C++ unless an
///   [`override_inherited!`](crate::override_inherited) directive names it.
pub trait CppSubclass<CppPeer: CppSubclassCppPeer>: CppPeerConstructor<CppPeer> {
    /// Return the field which holds the C++ peer object. This is normally
    /// implemented by the [`#[subclass]`][subclass] macro, but you're welcome
    /// to implement it yourself if you prefer.
    fn peer_holder(&self) -> &CppSubclassCppPeerHolder<CppPeer>;

    /// Return the field which holds the C++ peer object. This is normally
    /// implemented by the [`#[subclass]`][subclass] macro, but you're welcome
    /// to implement it yourself if you prefer.
    fn peer_holder_mut(&mut self) -> &mut CppSubclassCppPeerHolder<CppPeer>;

    /// Return a reference to the C++ part of this object pair.
    /// This can be used to register listeners, etc.
    fn peer(&self) -> &CppPeer {
        self.peer_holder().get()
    }

    /// Return a mutable reference to the C++ part of this object pair.
    /// This can be used to register listeners, etc.
    fn peer_mut(&mut self) -> Pin<&mut CppPeer> {
        self.peer_holder_mut().pin_mut()
    }

    /// Creates a new instance of this subclass. This instance is owned by the
    /// returned [`cxx::UniquePtr`] and thus would typically be returned immediately
    /// to C++ such that it can be owned on the C++ side.
    fn new_cpp_owned(me: Self) -> UniquePtr<CppPeer> {
        match make_cpp_owned_peer(me, |obj, holder| Ok::<_, Infallible>(obj.make_peer(holder))) {
            Ok(peer) => peer,
            Err(never) => match never {},
        }
    }

    /// As [`CppSubclass::new_cpp_owned`], but for a subclass whose peer
    /// constructor can throw - see [`CppPeerConstructor::try_make_peer`].
    ///
    /// If the C++ constructor throws, no peer is created and this subclass
    /// instance is dropped; nothing is left registered anywhere.
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_cpp_owned(me: Self) -> Result<UniquePtr<CppPeer>, crate::Exception> {
        make_cpp_owned_peer(me, Self::try_make_peer)
    }

    /// Creates a new instance of this subclass. This instance is not owned
    /// by C++, and therefore will be deleted when it goes out of scope in
    /// Rust.
    fn new_rust_owned(me: Self) -> Rc<RefCell<Self>> {
        match make_owning_peer(
            me,
            |obj, holder| Ok::<_, Infallible>(obj.make_peer(holder)),
            |me| CppSubclassRustPeerHolder::Unowned(Rc::downgrade(&me)),
        ) {
            Ok(peer) => peer,
            Err(never) => match never {},
        }
    }

    /// As [`CppSubclass::new_rust_owned`], but for a subclass whose peer
    /// constructor can throw - see [`CppPeerConstructor::try_make_peer`].
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_rust_owned(me: Self) -> Result<Rc<RefCell<Self>>, crate::Exception> {
        make_owning_peer(me, Self::try_make_peer, |me| {
            CppSubclassRustPeerHolder::Unowned(Rc::downgrade(&me))
        })
    }
}

/// Trait to be implemented by subclasses which are self-owned, i.e. not owned
/// externally by either Rust or C++ code, and thus need the ability to delete
/// themselves when some virtual function is called.
pub trait CppSubclassSelfOwned<CppPeer: CppSubclassCppPeer>: CppSubclass<CppPeer> {
    /// Creates a new instance of this subclass which owns itself.
    /// This is useful
    /// for observers (etc.) which self-register to listen to events.
    /// If an event occurs which would cause this to want to unregister,
    /// use [`CppSubclassSelfOwned::delete_self`].
    /// The return value may be useful to register this, etc. but can ultimately
    /// be discarded without destroying this object.
    fn new_self_owned(me: Self) -> Rc<RefCell<Self>> {
        match make_owning_peer(
            me,
            |obj, holder| Ok::<_, Infallible>(obj.make_peer(holder)),
            CppSubclassRustPeerHolder::Owned,
        ) {
            Ok(peer) => peer,
            Err(never) => match never {},
        }
    }

    /// As [`CppSubclassSelfOwned::new_self_owned`], but for a subclass whose
    /// peer constructor can throw - see
    /// [`CppPeerConstructor::try_make_peer`].
    ///
    /// # Errors
    ///
    /// Returns the [`crate::Exception`] the C++ peer constructor threw.
    fn try_new_self_owned(me: Self) -> Result<Rc<RefCell<Self>>, crate::Exception> {
        make_owning_peer(me, Self::try_make_peer, CppSubclassRustPeerHolder::Owned)
    }

    /// Relinquishes ownership from the C++ side. If there are no outstanding
    /// references from the Rust side, this will result in the destruction
    /// of this subclass instance.
    fn delete_self(&self) {
        self.peer().relinquish_ownership();
    }
}

/// Provides default constructors for subclasses which implement `Default`.
pub trait CppSubclassDefault<CppPeer: CppSubclassCppPeer>: CppSubclass<CppPeer> + Default {
    /// Create a Rust-owned instance of this subclass, initializing with default values. See
    /// [`CppSubclass`] for more details of the ownership models available.
    fn default_rust_owned() -> Rc<RefCell<Self>>;

    /// Create a C++-owned instance of this subclass, initializing with default values. See
    /// [`CppSubclass`] for more details of the ownership models available.
    fn default_cpp_owned() -> UniquePtr<CppPeer>;
}

impl<T, CppPeer> CppSubclassDefault<CppPeer> for T
where
    T: CppSubclass<CppPeer> + Default,
    CppPeer: CppSubclassCppPeer,
{
    fn default_rust_owned() -> Rc<RefCell<Self>> {
        Self::new_rust_owned(Self::default())
    }

    fn default_cpp_owned() -> UniquePtr<CppPeer> {
        Self::new_cpp_owned(Self::default())
    }
}

/// Provides default constructors for subclasses which implement `Default`
/// and are self-owning.
pub trait CppSubclassSelfOwnedDefault<CppPeer: CppSubclassCppPeer>:
    CppSubclassSelfOwned<CppPeer> + Default
{
    /// Create a self-owned instance of this subclass, initializing with default values. See
    /// [`CppSubclass`] for more details of the ownership models available.
    fn default_self_owned() -> Rc<RefCell<Self>>;
}

impl<T, CppPeer> CppSubclassSelfOwnedDefault<CppPeer> for T
where
    T: CppSubclassSelfOwned<CppPeer> + Default,
    CppPeer: CppSubclassCppPeer,
{
    fn default_self_owned() -> Rc<RefCell<Self>> {
        Self::new_self_owned(Self::default())
    }
}
