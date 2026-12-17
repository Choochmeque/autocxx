// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The error a `throws!` binding reports.

use std::any::TypeId;
use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};

use cxx::memory::UniquePtrTarget;
use cxx::{CxxString, UniquePtr};

use crate::{c_int, c_long, c_longlong, c_short, c_uint, c_ulong, c_ulonglong, c_ushort};

/// A C++ exception, caught at the boundary and handed back as the `Err` of a
/// function named by [`crate::throws!`].
///
/// Every `throws!` binding reports its failure as one of these: free
/// functions, methods, static methods and constructors, as well as the
/// [`moveit::new::TryNew`][crate::moveit::new::TryNew] recipe a throwing
/// constructor or by-value return hands back. [`Exception::what`] is the
/// message: a `std::exception`'s own
/// `what()`, or a fixed text for anything else C++ threw. [`fmt::Display`]
/// prints the same message and [`fmt::Debug`] the same as
/// [`cxx::Exception`]'s.
///
/// Where the `include_cpp!` block registers what C++ throws with
/// [`crate::exception!`], the error also holds a copy of the thrown object
/// for each registered class it is, or the thrown string or value:
/// [`Exception::is`] asks whether it holds one as a type and
/// [`Exception::take_as`] hands it over. A thrown string never shows in the
/// message.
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
/// class or string copy: [`Exception::is`] only looks at whether one is held,
/// or reads a kept enum value, and the message is Rust's own. Taking a copy needs `&mut self`. The thread which drops the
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
    #[must_use]
    pub fn what(&self) -> &str {
        self.inner.what()
    }

    /// Whether this error holds a copy of the thrown object as a `T`, which
    /// is whether [`Self::take_as`] would hand one over.
    ///
    /// For a class the test is the one a C++ `catch (const T&)` makes, so it
    /// answers `true` for the class thrown and for each registered class it
    /// derives from. For a string, a scalar or an enum it answers `true` when
    /// a registered type autocxx maps to `T` was thrown, matched exactly as a
    /// C++ `catch` matches it. It touches no C++ object: for an enum it reads
    /// the value kept.
    #[must_use]
    pub fn is<T: ExceptionType>(&self) -> bool {
        self.find::<T>().is_some()
    }

    /// Hands over the copy of the thrown object as a `T`, made when the
    /// exception was caught.
    ///
    /// What it hands over depends on what `T` is, as
    /// [`ExceptionType::Taken`] says:
    ///
    /// * a class: a `cxx::UniquePtr<T>` owning a copy. A copy is made for
    ///   each registered class the thrown object is, as a C++
    ///   `catch (const T&)` would see it: for the class thrown and for each
    ///   registered class it derives from. A copy taken as a base class is
    ///   made by the base's copy constructor and so is sliced: its virtual
    ///   methods run the base's versions.
    /// * [`cxx::CxxString`]: a `cxx::UniquePtr<CxxString>` owning a copy of
    ///   a thrown string of any kind the block registers, `std::string`,
    ///   `const char*` or `char*`. It holds the bytes C++ threw, which need
    ///   not be UTF-8.
    /// * a scalar or an enum: the value itself. A scalar is matched by the
    ///   exact type thrown, with no conversion: `throw 5;` throws an `int`,
    ///   which `take_as::<autocxx::c_long>()` does not hand over.
    ///
    /// Taking is destructive: a second `take_as::<T>()` answers `None`. The
    /// copies held as other types are untouched.
    ///
    /// `None` means there is nothing to hand over: what was thrown is not a
    /// `T`, the copy constructor threw or memory ran out while copying, the
    /// function's `include_cpp!` block does not register `T`, an enum value
    /// thrown is none of the enum's enumerators, or the copy was already
    /// taken.
    pub fn take_as<T: ExceptionType>(&mut self) -> Option<T::Taken> {
        let (entry, copy) = self.find::<T>()?;
        // SAFETY: `entry` points into the holder this error owns. `&mut self`
        // excludes every other access to it. Nulling the entry hands the
        // copy over, so neither this error nor the holder's destroy function
        // reaches it again.
        unsafe { entry.as_ptr().write(ptr::null_mut()) };
        // SAFETY: `copy` was the non-null entry `T` claims and just left the
        // holder, so it is taken this once. See `ExceptionType`.
        unsafe { T::__autocxx_exception_take(copy) }
    }

    /// The first entry of the holder which `T` claims and which holds a copy
    /// `T` accepts, with that copy.
    fn find<T: ExceptionType>(&self) -> Option<(NonNull<*mut c_void>, NonNull<c_void>)> {
        let copies = self.copies.as_ref()?;
        (0..copies.classes.count)
            .filter(|&index| T::__autocxx_exception_entry(copies.classes, index))
            .find_map(|index| {
                // SAFETY: `index` is within the holder's `count` entries.
                let entry = unsafe { copies.entries.add(index) };
                // SAFETY: `entry` points into the holder this error owns,
                // which lives as long as `self`. Only `&mut self` writes it,
                // so this read races with nothing.
                let copy = NonNull::new(unsafe { entry.as_ptr().read() })?;
                // SAFETY: a non-null entry `T` claims holds what `T` reads.
                // Only `take` hands it on, which needs `&mut self`.
                unsafe { T::__autocxx_exception_holds(copy) }.then_some((entry, copy))
            })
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
    const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<Exception>();
};

/// A type [`Exception::is`] and [`Exception::take_as`] ask about: a class or
/// an enum some [`crate::exception!`] registers, [`cxx::CxxString`] for a
/// thrown string, or one of the Rust types autocxx gives a C++ scalar.
///
/// autocxx implements it for each enum an `exception!` registers, in the
/// `include_cpp!` block which registers it, for every [`ExceptionClass`] and
/// for these types:
///
/// | Rust type | C++ types `exception!` registers as it |
/// |---|---|
/// | [`cxx::CxxString`] | `std::string`, `const char*`, `char*` |
/// | `bool` | `bool` |
/// | [`std::os::raw::c_char`] | `char` |
/// | `i8`, `u8` | `int8_t`, `uint8_t`, `signed char`, `unsigned char` |
/// | `i16`, `u16`, `i32`, `u32`, `i64`, `u64` | `int16_t` ... `uint64_t` |
/// | [`crate::c_short`], [`crate::c_ushort`] | `short`, `unsigned short` |
/// | [`crate::c_int`], [`crate::c_uint`] | `int`, `unsigned int` |
/// | [`crate::c_long`], [`crate::c_ulong`] | `long`, `unsigned long` |
/// | [`crate::c_longlong`], [`crate::c_ulonglong`] | `long long`, `unsigned long long` |
/// | `usize` | `size_t` |
/// | `f32`, `f64` | `float`, `double` |
///
/// `c_char` is `i8` or `u8`, as the target's `char` is signed or not, so it
/// asks about a thrown `char` and a thrown `int8_t` or `uint8_t` alike.
///
/// # Safety
///
/// Implementing it is a promise about the C++ autocxx generates for the
/// blocks registering `Self`, which only autocxx can make: in every holder of
/// copies a block's wrappers hand back, which the block's
/// [`ExceptionClasses`] describes, each entry
/// `__autocxx_exception_entry` claims is null or holds what
/// `__autocxx_exception_holds` and `__autocxx_exception_take` read, which may
/// be used and destroyed on any thread.
pub unsafe trait ExceptionType: Sized {
    /// What [`Exception::take_as`] hands over: a `cxx::UniquePtr<Self>`
    /// owning a copy for a class and for [`cxx::CxxString`], the value
    /// itself for a scalar or an enum.
    type Taken;

    /// Whether entry `index` of the holders `classes` describes is for
    /// `Self`.
    #[doc(hidden)]
    fn __autocxx_exception_entry(classes: &'static ExceptionClasses, index: usize) -> bool;

    /// Whether `copy`, the non-null content of an entry for `Self`, is
    /// something `Self` can stand for. It only reads, and may be called on
    /// several threads at once.
    ///
    /// # Safety
    ///
    /// `copy` is the content of an entry for `Self`, not yet taken.
    #[doc(hidden)]
    #[must_use]
    unsafe fn __autocxx_exception_holds(copy: NonNull<c_void>) -> bool {
        let _ = copy;
        true
    }

    /// Takes `copy`, the non-null content of an entry for `Self`.
    ///
    /// # Safety
    ///
    /// `copy` is the content of an entry for `Self`, which
    /// `__autocxx_exception_holds` accepts, and has just been removed from
    /// its holder: it is taken this once.
    #[doc(hidden)]
    unsafe fn __autocxx_exception_take(copy: NonNull<c_void>) -> Option<Self::Taken>;
}

/// A class registered by [`crate::exception!`], whose copy
/// [`Exception::take_as`] can hand over in a [`cxx::UniquePtr`].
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

// SAFETY: the entry claimed is the one `ExceptionClass` promises owns a `T`
// allocated with `new`, which is what `UniquePtr`'s deleter expects.
unsafe impl<T: ExceptionClass> ExceptionType for T {
    type Taken = UniquePtr<T>;

    fn __autocxx_exception_entry(classes: &'static ExceptionClasses, index: usize) -> bool {
        // Another block's holder has its own entries, whatever the index says.
        ptr::eq(classes, T::__autocxx_exception_classes())
            && index == T::__autocxx_exception_index()
    }

    unsafe fn __autocxx_exception_take(copy: NonNull<c_void>) -> Option<UniquePtr<T>> {
        // SAFETY: the copy is a `T` allocated with `new`, which the caller
        // has removed from the holder, so this `UniquePtr` is its only owner.
        Some(unsafe { UniquePtr::from_raw(copy.as_ptr().cast::<T>()) })
    }
}

// SAFETY: an entry `ExceptionClasses::with_values` lists as a `CxxString`
// owns a `std::string` allocated with `new`, as `UniquePtr`'s deleter
// expects. A `std::string` may move between threads.
unsafe impl ExceptionType for CxxString {
    type Taken = UniquePtr<Self>;

    fn __autocxx_exception_entry(classes: &'static ExceptionClasses, index: usize) -> bool {
        classes.is_value::<Self>(index)
    }

    unsafe fn __autocxx_exception_take(copy: NonNull<c_void>) -> Option<UniquePtr<Self>> {
        // SAFETY: the copy is a `std::string` allocated with `new`, which the
        // caller has removed from the holder, so this `UniquePtr` is its only
        // owner.
        Some(unsafe { UniquePtr::from_raw(copy.as_ptr().cast::<Self>()) })
    }
}

/// `ExceptionType` for scalars, which the holder keeps by value.
macro_rules! exception_scalar {
    ($($ty:ty),*) => {
        $(
            // SAFETY: an entry `ExceptionClasses::with_values` lists as this
            // type points at a value C++ stored, inside the holder, of the C++
            // type autocxx maps to this one: same size and representation, so
            // a valid value of it (a C++ `bool` is 0 or 1). Reading it takes
            // nothing which needs destroying.
            unsafe impl ExceptionType for $ty {
                type Taken = $ty;

                fn __autocxx_exception_entry(
                    classes: &'static ExceptionClasses,
                    index: usize,
                ) -> bool {
                    classes.is_value::<Self>(index)
                }

                unsafe fn __autocxx_exception_take(copy: NonNull<c_void>) -> Option<$ty> {
                    // SAFETY: `copy` points at a value of this type, which the
                    // holder need not align as Rust would.
                    Some(unsafe { copy.as_ptr().cast::<$ty>().read_unaligned() })
                }
            }
        )*
    };
}

exception_scalar!(
    bool,
    i8,
    u8,
    i16,
    u16,
    i32,
    u32,
    i64,
    u64,
    usize,
    f32,
    f64,
    c_short,
    c_ushort,
    c_int,
    c_uint,
    c_long,
    c_ulong,
    c_longlong,
    c_ulonglong
);

/// What one `include_cpp!` block registers, as far as an [`Exception`] needs
/// to know it: how many entries the block's holder of copies has, which of
/// them hold strings and scalars and as which Rust type, and how to destroy a
/// holder. Each block has its own, as a `static`, whose address identifies
/// the block.
#[doc(hidden)]
pub struct ExceptionClasses {
    count: usize,
    destroy: unsafe fn(*mut c_void),
    values: &'static [ExceptionValue],
}

impl ExceptionClasses {
    /// # Safety
    ///
    /// `destroy` destroys a holder of `count` entries the block's capture
    /// function allocated, deleting each copy left in it as the class it was
    /// made as.
    #[doc(hidden)]
    pub const unsafe fn new(count: usize, destroy: unsafe fn(*mut c_void)) -> Self {
        Self {
            count,
            destroy,
            values: &[],
        }
    }

    /// # Safety
    ///
    /// As [`Self::new`], and each of `values` names an entry below `count`
    /// which is null or holds what its type's [`ExceptionType`] reads: a
    /// `std::string` allocated with `new` and owned by the entry for a
    /// [`cxx::CxxString`], or a value inside the holder, of the C++ type
    /// autocxx maps to the Rust type, for a scalar. `destroy` deletes each
    /// string left in its entry and nothing a scalar entry points at.
    #[doc(hidden)]
    pub const unsafe fn with_values(
        count: usize,
        destroy: unsafe fn(*mut c_void),
        values: &'static [ExceptionValue],
    ) -> Self {
        Self {
            count,
            destroy,
            values,
        }
    }

    /// Whether `values` lists entry `index` as a `T`.
    fn is_value<T: 'static>(&self, index: usize) -> bool {
        self.values
            .iter()
            .any(|value| value.index == index && (value.type_id)() == TypeId::of::<T>())
    }
}

/// One entry of a holder which keeps a string or a scalar, and the Rust type
/// [`Exception::take_as`] hands it over as.
#[doc(hidden)]
pub struct ExceptionValue {
    index: usize,
    type_id: fn() -> TypeId,
}

impl ExceptionValue {
    #[doc(hidden)]
    #[must_use]
    pub const fn new<T: ExceptionType + 'static>(index: usize) -> Self {
        Self {
            index,
            type_id: TypeId::of::<T>,
        }
    }
}

/// The copies a block's capture function made of one thrown object.
struct Copies {
    /// The C++ holder: `classes.count` nullable pointers, entry `i` holding
    /// a copy as the block's `i`th registered type.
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
// Shared access reads the entries' pointer values and the plain values a
// scalar or enum entry points at inside the holder, never a class or string
// copy; such a copy is reached through `&mut` or destroyed on drop, on
// whichever thread holds the value. `exception!`'s documented promise is that
// each registered class's copies may be used and destroyed on another thread
// than the one which made them. A `std::string` may be.
unsafe impl Send for Copies {}
// SAFETY: shared access reads pointer values and plain values which nothing
// writes while it is shared, as above.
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
    #[must_use]
    pub const fn new(classes: &'static ExceptionClasses) -> Self {
        Self {
            entries: ptr::null_mut(),
            classes,
        }
    }

    /// Where the wrapper writes the holder, typed as the bridge declares the
    /// parameter. Valid while `self` stays where it is.
    #[doc(hidden)]
    pub const fn as_mut_ptr<H>(&mut self) -> *mut *mut H {
        ptr::addr_of_mut!(self.entries).cast()
    }

    /// The error for `inner`, with the copies the wrapper handed back.
    #[doc(hidden)]
    #[must_use]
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
