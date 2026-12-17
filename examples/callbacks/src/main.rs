// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// Rust functions and closures handed to C++: as a `std::function`, as a
// plain function pointer and as a function pointer with a `void*` context.

use std::cell::RefCell;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("events::for_each_reading")
    generate!("events::sum_transformed")
    generate!("events::walk")
    generate!("events::subscribe")
    generate!("events::unsubscribe")
    generate!("events::raise_alarm")
    generate!("events::make_adder")
    // The pointer and `void*` pairs become one closure parameter. `scope`
    // says how long C++ may call it.
    callback!("events::walk", scope = call)
    callback!("events::subscribe", scope = notified, destroy = "release")
}

const fn square(v: i32) -> i32 {
    v * v
}

fn main() -> Result<(), autocxx::Exception> {
    // A `std::function` takes any `Fn + Send + Sync + 'static` closure: C++
    // may keep it and call it from any thread, so state goes in an `Arc`.
    let total = Arc::new(AtomicI32::new(0));
    let sum = Arc::clone(&total);
    ffi::events::for_each_reading(move |reading| {
        sum.fetch_add(reading, Ordering::SeqCst);
    });
    println!("readings add up to {}", total.load(Ordering::SeqCst));

    // A function pointer has nowhere to keep captured state: pass a function
    // or a closure which captures nothing. Capturing fails to compile.
    println!("sum of squares: {}", ffi::events::sum_transformed(square));
    println!(
        "sum plus one each: {}",
        ffi::events::sum_transformed(|v| v + 1)
    );
    // The raw `_fn` entry point takes an `Option`; `None` is a null pointer.
    // SAFETY: `sum_transformed` checks for null and keeps no pointer.
    let as_is = unsafe { ffi::events::sum_transformed_fn(None) };
    println!("sum as is: {as_is}");

    // `scope = call`: C++ calls back only during the call, so the closure may
    // borrow locals and need not be `Send`.
    let visited = RefCell::new(Vec::new());
    ffi::events::walk(3, 6, |i| visited.borrow_mut().push(i));
    println!("walked {:?}", visited.borrow());

    // `scope = notified`: C++ keeps the closure until it calls the destroy
    // function, which drops it and what it captured.
    let alarms = Arc::new(AtomicI32::new(0));
    let seen = Arc::clone(&alarms);
    ffi::events::subscribe(move |level| {
        println!("  alarm at level {level}");
        seen.fetch_add(1, Ordering::SeqCst);
    });
    ffi::events::raise_alarm(2);
    ffi::events::raise_alarm(5);
    ffi::events::unsubscribe();
    ffi::events::raise_alarm(9);
    println!(
        "{} alarms heard; closure released: {}",
        alarms.load(Ordering::SeqCst),
        Arc::strong_count(&alarms) == 1
    );

    // A `std::function` made in C++ is called with `call`, which returns a
    // `Result` as calling an empty one throws.
    let add_ten = ffi::events::make_adder(10);
    println!("C++ adder: 10 + 5 = {}", add_ten.call(5)?);
    Ok(())
}
