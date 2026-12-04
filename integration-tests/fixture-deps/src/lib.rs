// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The dependencies autocxx's test fixtures are built with, and nothing else.
//!
//! The integration-test harness builds each fixture as a package whose
//! dependencies are this package's, plus this package itself, whose build
//! script carries the link search path the fixture needs. A package is
//! depended upon through its library, so there is one, and it is empty.
