// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <vector>

template <typename T, int N> struct Arr {
    T v[N];
};

struct ByPointer {
    std::vector<Arr<float, 4>> *p;
};

struct ByValue {
    std::vector<Arr<float, 4>> v;
};
