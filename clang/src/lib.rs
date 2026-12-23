// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Runs the `autocxx-clang` extractor on a C++ header and returns the
//! declaration and type graph it reports, IR-1, validated and owned.
//!
//! The extractor is a separate executable built from `extractor/` in this
//! crate against LLVM 21 or 22. Building this crate needs no LLVM:
//!
//! ```sh
//! cmake -S clang/extractor -B <build dir> -DCMAKE_PREFIX_PATH=<LLVM prefix>
//! cmake --build <build dir>
//! ```
//!
//! The executable is the path the caller gives, or else the one in
//! [`EXECUTABLE_ENV`]:
//!
//! ```no_run
//! use autocxx_clang::{Clang, Executable, Request};
//!
//! # fn main() -> Result<(), autocxx_clang::Error> {
//! let clang = Clang::new(Executable::locate(None)?);
//! let unit = clang.extract(
//!     &Request::header_contents("a.h", "struct A { int x; };")
//!         .arg("-std=c++17")
//!         .select("A"),
//! )?;
//! print!("{}", unit.dump());
//! # Ok(())
//! # }
//! ```
//!
//! The extractor reads one JSON request on stdin and writes one JSON response
//! on stdout. Both are protocol [`PROTOCOL`], internal and versioned: client
//! and extractor are released together and each refuses the other's
//! protocol when it differs.

mod convert;
mod dump;
mod error;
mod executable;
pub mod model;
mod process;
mod request;
mod wire;

pub use dump::Dump;
pub use error::{Error, ExecutableSource, Refusal};
pub use executable::{Executable, EXECUTABLE_ENV};
pub use model::{DependencyMode, TranslationUnit};
pub use request::{Clang, Closure, Request};
pub use wire::PROTOCOL;
