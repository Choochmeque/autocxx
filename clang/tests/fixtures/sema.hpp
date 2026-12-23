// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <vector>

struct HoldsRef {
    int &r;
};

template <typename T> struct Wrap {
    Wrap() noexcept(noexcept(T())) {}
    T value;
};

struct Thrower {
    Thrower() {}
};

struct Uses {
    Wrap<int> quiet;
    Wrap<Thrower> loud;
};
