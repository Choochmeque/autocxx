// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use autocxx::prelude::*;

include_cpp! {
    // C++ headers we want to include.
    #include "cpp.h"
    safety!(unsafe)
    // A non-trivial C++ type
    generate!("MessageBuffer")
    // One whose constructor may throw
    generate!("Greeting")
    throws!("Greeting::Greeting")
}

/// Constructs a `Greeting` on the stack. Its constructor may throw, so
/// `slot!` reserves the storage and `try_emplace` constructs into it, handing
/// back the C++ exception as an `Err`.
fn greet(repeats: u32) -> Result<String, autocxx::Exception> {
    autocxx::moveit::slot!(storage);
    let greeting = storage.try_emplace(ffi::Greeting::new(repeats))?;
    Ok(greeting.get().to_string_lossy().into_owned())
}

fn main() -> Result<(), autocxx::Exception> {
    // Put the non-trivial C++ type on the Rust stack.
    moveit! { let mut msg = ffi::MessageBuffer::new(); }
    // Call methods on it.
    msg.as_mut().add_blurb("Hello");
    msg.as_mut().add_blurb(" world!");

    assert_eq!(
        msg.get().as_ref().unwrap().to_string_lossy(),
        "Hello world!"
    );

    assert_eq!(greet(2)?, "hello hello ");
    match greet(4) {
        Ok(_) => panic!("four repeats should have thrown"),
        Err(e) => assert_eq!(e.what(), "at most three repeats"),
    }
    Ok(())
}
