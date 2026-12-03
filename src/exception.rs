// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The error a `throws!` binding reports.

use std::fmt;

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
/// It converts to and from [`cxx::Exception`], so `?` works in either
/// direction:
///
/// ```ignore
/// fn old_signature() -> Result<u32, cxx::Exception> {
///     Ok(ffi::might_throw()?)
/// }
/// ```
///
/// It is `Send`, `Sync` and `'static`, so `?` also takes it into
/// `Box<dyn std::error::Error + Send + Sync>` and into `anyhow::Error`.
pub struct Exception {
    inner: cxx::Exception,
}

impl Exception {
    /// The message the exception carried: what a `std::exception`'s `what()`
    /// returned, or `C++ threw an exception which is not a std::exception`
    /// for anything else.
    pub fn what(&self) -> &str {
        self.inner.what()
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

/// Wraps the error `cxx` reports, keeping its message.
impl From<cxx::Exception> for Exception {
    fn from(inner: cxx::Exception) -> Self {
        Self { inner }
    }
}

/// Hands back the [`cxx::Exception`] this was made from.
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
