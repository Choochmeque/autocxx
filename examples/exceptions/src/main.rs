// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// C++ exceptions arriving in Rust as `Result<T, autocxx::Exception>`.

use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("config::parse_port")
    generate!("config::Connection")
    // Each function which may throw is named. An exception leaving a
    // function no `throws!` names ends the process.
    throws!("config::parse_port")
    throws!("config::Connection::Connection")
    throws!("config::Connection::send")
    // Keep a copy of what these throw, beyond the message. Registering a
    // class promises its copies hold no pointer into the thrower and may
    // move to another thread, as one holding a message and numbers does.
    exception!("config::ParseError")
    exception!("int")
}

fn parse(text: &str) {
    cxx::let_cxx_string!(text_cxx = text);
    match ffi::config::parse_port(&text_cxx) {
        Ok(port) => println!("{text:?} is port {port}"),
        Err(mut e) => {
            // `what()` is the message of any `std::exception`.
            println!("{text:?} refused: {}", e.what());
            // A registered class arrives as a copy, here for its column.
            if let Some(error) = e.take_as::<ffi::config::ParseError>() {
                println!("  first bad character at column {}", error.column());
            }
        }
    }
}

fn connections() -> Result<(), autocxx::Exception> {
    // A constructor named in `throws!` hands back a `TryNew`, finished with
    // the `try_` form of `within_unique_ptr` and its kin.
    let connection = ffi::config::Connection::new(8080).try_within_unique_ptr()?;
    println!("connected on port {}", connection.port());

    match ffi::config::Connection::new(0).try_within_unique_ptr() {
        Ok(_) => println!("port 0 accepted"),
        Err(e) => println!("port 0 refused: {e}"),
    }

    // A `const std::string&` parameter takes a `&CxxString`.
    cxx::let_cxx_string!(hello = "hello");
    connection.send(&hello)?;
    println!("sent hello");

    // C++ may throw something other than a `std::exception`. Its message is
    // a fixed one, and the value is kept only for a registered type.
    cxx::let_cxx_string!(empty = "");
    if let Err(mut e) = connection.send(&empty) {
        println!("empty message refused: {}", e.what());
        if let Some(code) = e.take_as::<c_int>() {
            println!("  C++ threw the int {}", code.0);
        }
    }
    Ok(())
}

fn main() -> Result<(), autocxx::Exception> {
    parse("8080");
    parse("80a0");
    parse("70000");
    parse("");
    connections()
}
