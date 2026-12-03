// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The error a `throws!` binding reports.

use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};

use cxx::memory::UniquePtrTarget;
use cxx::UniquePtr;

/// A C++ exception, caught at the boundary and handed back as the `Err` of a
/// function named by [`crate::throws!`].
///
/// Every `throws!` binding reports its failure as one of these: free
/// functions, methods, static methods and constructors, as well as the
/// [`moveit::new::TryNew`] recipe a throwing constructor or by-value return
/// hands back. [`Exception::what`] is the message: a `std::exception`'s own
/// `what()`, or a fixed text for anything else C++ threw. [`fmt::Display`]
/// prints the same message and [`fmt::Debug`] the same as
/// [`cxx::Exception`]'s.
///
/// Where the `include_cpp!` block registers the classes C++ throws with
/// [`crate::exception!`], the error also holds a copy of the thrown object
/// for each registered class it is: [`Exception::is`] asks whether it holds
/// one for a class and [`Exception::take_as`] hands it over.
///
/// ```ignore
/// match ffi::parse(input) {
///     Ok(v) => v,
///     Err(mut e) => match e.take_as::<ffi::ParseError>() {
///         Some(pe) => report(pe.line(), pe.column()),
///         None => eprintln!("{e}"),
///     },
/// }
/// ```
///
/// It converts to and from [`cxx::Exception`], so `?` works in either
/// direction:
///
/// ```ignore
/// fn old_signature() -> Result<u32, cxx::Exception> {
///     Ok(ffi::might_throw()?)
/// }
/// ```
///
/// Converting to a [`cxx::Exception`] keeps the message and destroys the
/// copies; converting from one gives an error with the message and no copies.
///
/// It is `Send`, `Sync` and `'static`, so `?` also takes it into
/// `Box<dyn std::error::Error + Send + Sync>` and into `anyhow::Error`, copies
/// and all. That holds because nothing reached through `&self` touches a
/// copy: [`Exception::is`] only looks at whether one is held and the message
/// is Rust's own. Taking a copy needs `&mut self`. The thread which drops the
/// error destroys the copies left in it, which the promise `exception!` makes
/// allows.
pub struct Exception {
    inner: cxx::Exception,
    copies: Option<Copies>,
}

impl Exception {
    /// The message the exception carried: what a `std::exception`'s `what()`
    /// returned, or `C++ threw an exception which is not a std::exception`
    /// for anything else.
    pub fn what(&self) -> &str {
        self.inner.what()
    }

    /// Whether this error holds a copy of the thrown object as a `T`, which
    /// is whether [`Self::take_as`] would hand one over.
    ///
    /// The test is the one a C++ `catch (const T&)` makes, so it answers
    /// `true` for the class thrown and for each registered class it derives
    /// from. It touches no C++ object.
    pub fn is<T: ExceptionClass>(&self) -> bool {
        // SAFETY: `entry` points into the holder this error owns, which lives
        // as long as `self`. Only `&mut self` writes it, so this read races
        // with nothing.
        self.entry::<T>()
            .is_some_and(|entry| unsafe { !entry.as_ptr().read().is_null() })
    }

    /// Hands over the copy of the thrown object as a `T`, made when the
    /// exception was caught.
    ///
    /// A copy is made for each registered class the thrown object is, as a
    /// C++ `catch (const T&)` would see it: for the class thrown and for each
    /// registered class it derives from. A copy taken as a base class is
    /// made by the base's copy constructor and so is sliced: its virtual
    /// methods run the base's versions.
    ///
    /// Taking is destructive: a second `take_as::<T>()` answers `None`. The
    /// copies held for other classes are untouched.
    ///
    /// `None` means there is no copy to hand over: what was thrown is not a
    /// `T`, the copy constructor threw or memory ran out while copying, the
    /// function's `include_cpp!` block does not register `T`, or the copy was
    /// already taken.
    pub fn take_as<T: ExceptionClass>(&mut self) -> Option<UniquePtr<T>> {
        let entry = self.entry::<T>()?;
        // SAFETY: `entry` points into the holder this error owns. `&mut self`
        // excludes every other access to it. Nulling the entry hands the
        // copy over, so the holder's destroy function will not delete it.
        let copy = unsafe { entry.as_ptr().replace(ptr::null_mut()) };
        // SAFETY: a non-null entry at `T`'s index in a holder of `T`'s own
        // block owns a `T` the capture function allocated with `new`, which is
        // what `UniquePtr`'s deleter expects. See `ExceptionClass`.
        (!copy.is_null()).then(|| unsafe { UniquePtr::from_raw(copy.cast::<T>()) })
    }

    /// The holder entry for `T`, where this error holds copies made by the
    /// block which registered `T`.
    fn entry<T: ExceptionClass>(&self) -> Option<NonNull<*mut c_void>> {
        let copies = self.copies.as_ref()?;
        let index = T::__autocxx_exception_index();
        // Another block's holder has its own entries, whatever the index says.
        if !ptr::eq(copies.classes, T::__autocxx_exception_classes())
            || index >= copies.classes.count
        {
            return None;
        }
        // SAFETY: `index` is within the holder's `count` entries.
        Some(unsafe { copies.entries.add(index) })
    }
}

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.inner, f)
    }
}

impl fmt::Debug for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.inner, f)
    }
}

impl std::error::Error for Exception {}

/// Wraps the error `cxx` reports, keeping its message. The result holds no
/// copies.
impl From<cxx::Exception> for Exception {
    fn from(inner: cxx::Exception) -> Self {
        Self {
            inner,
            copies: None,
        }
    }
}

/// Hands back the [`cxx::Exception`] this was made from, destroying any
/// copies it held.
impl From<Exception> for cxx::Exception {
    fn from(exception: Exception) -> Self {
        exception.inner
    }
}

// `?` into `Box<dyn Error + Send + Sync>` and `anyhow::Error` relies on these.
const _: fn() = || {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<Exception>();
};

/// A class registered by [`crate::exception!`], whose copy
/// [`Exception::take_as`] can hand over.
///
/// autocxx implements it for each class an `exception!` registers, in the
/// `include_cpp!` block which registers it. Nothing else implements it.
///
/// # Safety
///
/// Implementing it is a promise about the C++ autocxx generates for one
/// block, which only autocxx can make: in every holder of copies that block's
/// wrappers hand back, which `__autocxx_exception_classes()` describes, entry
/// `__autocxx_exception_index()` is null or owns a `Self` allocated with
/// `new` that may be used and destroyed on any thread.
pub unsafe trait ExceptionClass: UniquePtrTarget + Sized {
    #[doc(hidden)]
    fn __autocxx_exception_classes() -> &'static ExceptionClasses;
    #[doc(hidden)]
    fn __autocxx_exception_index() -> usize;
}

/// The classes one `include_cpp!` block registers, as far as an
/// [`Exception`] needs to know them: how many entries the block's holder of
/// copies has and how to destroy one. Each block has its own, as a
/// `static`, whose address identifies the block.
#[doc(hidden)]
pub struct ExceptionClasses {
    count: usize,
    destroy: unsafe fn(*mut c_void),
}

impl ExceptionClasses {
    /// # Safety
    ///
    /// `destroy` destroys a holder of `count` entries the block's capture
    /// function allocated, deleting each copy left in it as the class it was
    /// made as.
    #[doc(hidden)]
    pub const unsafe fn new(count: usize, destroy: unsafe fn(*mut c_void)) -> Self {
        Self { count, destroy }
    }
}

/// The copies a block's capture function made of one thrown object.
struct Copies {
    /// The C++ holder: `classes.count` nullable pointers, entry `i` owning a
    /// copy of the block's `i`th class.
    entries: NonNull<*mut c_void>,
    classes: &'static ExceptionClasses,
}

impl Drop for Copies {
    fn drop(&mut self) {
        // SAFETY: the holder came from the capture function of the block
        // `classes` describes, nothing else owns it and it is destroyed once,
        // here.
        unsafe { (self.classes.destroy)(self.entries.as_ptr().cast()) }
    }
}

// SAFETY: the holder and the copies in it are owned by this value alone.
// Shared access reads the entries' pointer values and never a copy; a copy is
// reached through `&mut` or destroyed on drop, on whichever thread holds the
// value. `exception!`'s documented promise is that each registered class's
// copies may be used and destroyed on another thread than the one which made
// them.
unsafe impl Send for Copies {}
// SAFETY: shared access reads pointer values and nothing else, as above.
unsafe impl Sync for Copies {}

/// The hidden out-parameter of a `throws!` function's wrapper in a block
/// which registers `exception!` classes. Owns the holder the wrapper hands
/// back until it moves into an [`Exception`]. Destroys it if it never does.
#[doc(hidden)]
pub struct ExceptionSlot {
    entries: *mut c_void,
    classes: &'static ExceptionClasses,
}

impl ExceptionSlot {
    #[doc(hidden)]
    pub fn new(classes: &'static ExceptionClasses) -> Self {
        Self {
            entries: ptr::null_mut(),
            classes,
        }
    }

    /// Where the wrapper writes the holder, typed as the bridge declares the
    /// parameter. Valid while `self` stays where it is.
    #[doc(hidden)]
    pub fn as_mut_ptr<H>(&mut self) -> *mut *mut H {
        ptr::addr_of_mut!(self.entries).cast()
    }

    /// The error for `inner`, with the copies the wrapper handed back.
    #[doc(hidden)]
    pub fn into_exception(mut self, inner: cxx::Exception) -> Exception {
        let entries = std::mem::replace(&mut self.entries, ptr::null_mut());
        Exception {
            inner,
            copies: NonNull::new(entries.cast()).map(|entries| Copies {
                entries,
                classes: self.classes,
            }),
        }
    }
}

impl Drop for ExceptionSlot {
    fn drop(&mut self) {
        if !self.entries.is_null() {
            // SAFETY: only the block's own wrapper writes a holder here.
            // `classes` describes that block. The holder was never handed on.
            unsafe { (self.classes.destroy)(self.entries) }
        }
    }
}
