// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use autocxx::prelude::*;

include_cpp! {
    #include "geometry.h"
    safety!(unsafe)
    generate_pod!("Vec2")
    generate!("Polygon")
    generate!("Text")
}

use ffi::Vec2;

// The operators are methods; a Rust operator is one impl away where the C++
// one means what the trait does.
impl std::ops::Add for &Vec2 {
    type Output = Vec2;
    fn add(self, other: Self) -> Vec2 {
        self.operator_add(other)
    }
}

fn main() {
    let a = Vec2 { x: 1.0, y: 2.0 };
    let b = Vec2 { x: 0.5, y: -1.0 };

    let sum = a.operator_add(&b);
    assert_eq!((sum.x, sum.y), (1.5, 1.0));
    let difference = a.operator_sub(&b);
    assert_eq!((difference.x, difference.y), (0.5, 3.0));
    let negated = a.operator_neg();
    assert_eq!((negated.x, negated.y), (-1.0, -2.0));
    // `2.0 * a`: the class is the right operand.
    let scaled = a.operator_rmul(2.0);
    assert_eq!((scaled.x, scaled.y), (2.0, 4.0));
    let traited = &a + &b;
    assert_eq!((traited.x, traited.y), (1.5, 1.0));

    let mut c = Vec2 { x: 1.0, y: 2.0 };
    std::pin::Pin::new(&mut c).operator_add_assign(&b);
    assert_eq!((c.x, c.y), (1.5, 1.0));

    // `out << sum`.
    let mut text = ffi::Text::new().within_unique_ptr();
    sum.write_to(text.pin_mut().stream());
    assert_eq!(text.str().to_string_lossy(), "(1.5, 1)");
    println!("a + b = {}", text.str());

    let mut polygon = ffi::Polygon::new().within_unique_ptr();
    // `polygon << a << b << c`, each call returning the polygon.
    polygon
        .pin_mut()
        .operator_shl(&a)
        .operator_shl(&b)
        .operator_shl(&c);
    assert_eq!(polygon.size(), 3);
    polygon.pin_mut().operator_index(0).x = 10.0;
    polygon.pin_mut().operator_inc();
    let first = polygon.pin_mut().operator_index(0);
    assert_eq!((first.x, first.y), (11.0, 3.0));

    let mut text = ffi::Text::new().within_unique_ptr();
    polygon.write_to(text.pin_mut().stream());
    println!("polygon = {}", text.str());
}
