// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// C++ enums as integer newtypes, and C++ default arguments through the
// `_omit<N>` forms of a function.

use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("thermo::Thermostat")
    generate!("thermo::describe")
    // The default newtype plus `|`, `&`, `|=` and `&=`.
    enum_style!(BitfieldEnum, "thermo::Feature")
}

use ffi::thermo::{Feature, Level, Thermostat};

// An enum is a newtype over its underlying integer, here `Level(pub u8)`,
// and its enumerators are constants. C++ may store a value no enumerator
// names, so a `match` needs a wildcard arm. Give the C++ enum an underlying
// type: without one, MSVC and GCC or Clang may pick integers of different
// signedness for `.0`.
fn level_name(level: Level) -> String {
    match level {
        Level::Off => "off".to_string(),
        Level::Low => "low".to_string(),
        Level::High => "high".to_string(),
        Level(other) => format!("unnamed level {other}"),
    }
}

fn enums(thermostat: &mut cxx::UniquePtr<Thermostat>) {
    println!("level: {}", level_name(thermostat.level()));
    thermostat.pin_mut().set_level(Level::High);
    println!("level: {}", level_name(thermostat.level()));
    // Any value of the underlying type round-trips through C++ unchanged.
    thermostat.pin_mut().set_level(Level(7));
    println!("level: {}", level_name(thermostat.level()));

    thermostat.pin_mut().enable(Feature::Fan | Feature::Timer);
    let features = thermostat.features();
    for (name, flag) in [
        ("fan", Feature::Fan),
        ("heat", Feature::Heat),
        ("timer", Feature::Timer),
    ] {
        // No `Debug` or `Display` is derived: `.0` is the integer.
        println!("  {name}: {}", (features & flag).0 != 0);
    }
    println!("features as bits: {:#05b}", features.0);
}

fn defaults(thermostat: &mut cxx::UniquePtr<Thermostat>) {
    // `_omit1` leaves out the last argument, so C++ supplies its default.
    println!("raised to {}", thermostat.pin_mut().raise_omit1());
    println!("raised to {}", thermostat.pin_mut().raise(3));

    let target = thermostat.target();
    // `_omit<N>` leaves out the last N arguments: never one in the middle.
    println!("{}", ffi::thermo::describe_omit2(target).to_string_lossy());
    cxx::let_cxx_string!(fahrenheit = "F");
    println!(
        "{}",
        ffi::thermo::describe_omit1(64, &fahrenheit).to_string_lossy()
    );
    cxx::let_cxx_string!(celsius = "degrees C");
    println!(
        "{}",
        ffi::thermo::describe(target, &celsius, true).to_string_lossy()
    );
}

fn main() {
    // A constructor's forms are `new_omit<N>`, finished like `new`.
    let mut thermostat = Thermostat::new_omit1(20).within_unique_ptr();
    println!("starts at {}", thermostat.target());
    enums(&mut thermostat);
    defaults(&mut thermostat);
}
