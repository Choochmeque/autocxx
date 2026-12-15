// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// Standard containers from C++: a `std::map`, a `std::set`, a
// `std::multimap`, a `std::list` and a `std::pair`, read and changed from
// Rust. Nothing is copied into a Rust collection unless Rust collects it.

use autocxx::prelude::*;

include_cpp! {
    #include "input.h"
    safety!(unsafe_ffi)
    generate!("shop::opening_stock")
    generate!("shop::total_units")
    generate!("shop::best_stocked")
    generate!("shop::Shop")
}

use ffi::shop::Stock;

fn print_stock(stock: &Stock) {
    // A map yields `(&K, &V)` in its comparator's order. A `uint32_t` mapped
    // type is `c_uint` here, not `u32`.
    for (name, units) in stock {
        println!("  {}: {}", name.to_string_lossy(), units.0);
    }
}

fn maps() {
    // A map returned by value arrives in a `UniquePtr`.
    let mut stock = ffi::shop::opening_stock();
    println!("opening stock, {} items:", stock.len());
    print_stock(&stock);

    // A `std::string` key takes a `&str`, which builds a C++ string per call.
    // Build one with `let_cxx_string!` to reuse it.
    cxx::let_cxx_string!(pears = "pears");
    if let Some(units) = stock.get(&pears) {
        println!("pears in stock: {}", units.0);
    }
    // `index_mut` changes a value in place. Unlike C++'s `operator[]` a
    // missing key answers `None` and inserts nothing.
    if let Some(units) = stock.pin_mut().index_mut(&pears) {
        *units = c_uint(units.0 + 4);
    }
    println!(
        "index_mut on cherries: {:?}",
        stock.pin_mut().index_mut("cherries").map(|units| units.0)
    );

    // `try_insert` leaves an existing entry alone, unlike `HashMap::insert`.
    // `insert_or_assign` overwrites.
    println!(
        "try_insert apples: {}",
        stock.pin_mut().try_insert("apples", c_uint(99))
    );
    println!(
        "try_insert cherries: {}",
        stock.pin_mut().try_insert("cherries", c_uint(8))
    );
    println!(
        "insert_or_assign apples: {}",
        stock.pin_mut().insert_or_assign("apples", c_uint(6))
    );
    println!("erase plums: {}", stock.pin_mut().erase("plums"));

    println!(
        "stock now, {} units in all:",
        ffi::shop::total_units(&stock)
    );
    print_stock(&stock);

    // A `std::pair` returned by value: `first()` and `second()` borrow it.
    let best = ffi::shop::best_stocked(&stock);
    println!(
        "best stocked: {} ({})",
        best.first().to_string_lossy(),
        best.second()
    );
}

fn sets_and_sequences() {
    let mut shop = ffi::shop::Shop::new().within_unique_ptr();

    // A set iterates in order and looks keys up with `contains`.
    let tags: Vec<String> = shop
        .tags()
        .iter()
        .map(|t| t.to_string_lossy().into_owned())
        .collect();
    println!("tags: {}", tags.join(", "));
    println!("tagged organic: {}", shop.tags().contains("organic"));
    // Changes go through the non-`const` accessor, which needs `pin_mut()`.
    println!(
        "add organic: {}",
        shop.pin_mut().edit_tags().try_insert("organic")
    );
    println!(
        "add local again: {}",
        shop.pin_mut().edit_tags().try_insert("local")
    );
    println!("tags now: {}", shop.tags().len());

    // A multimap has no `get`: `get_all` walks every entry under a key, each
    // a `std::pair<const K, V>` read through `first()` and `second()`.
    let customer = c_uint(1);
    println!(
        "customer 1 placed {} orders:",
        shop.orders().count(&customer)
    );
    for order in shop.orders().get_all(&customer) {
        println!(
            "  #{} {}",
            order.first().0,
            order.second().to_string_lossy()
        );
    }

    // A list changes at either end.
    shop.pin_mut().deliveries().push_front(c_uint(1));
    shop.pin_mut().deliveries().push_back(c_uint(14));
    println!(
        "dropped the last: {}",
        shop.pin_mut().deliveries().pop_back()
    );
    let days: Vec<u32> = shop.pin_mut().deliveries().iter().map(|d| d.0).collect();
    println!("deliveries due in days: {days:?}");
}

fn main() {
    maps();
    sets_and_sequences();
}
