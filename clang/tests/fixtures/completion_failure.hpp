// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

template <typename T> struct Rejects {
    static_assert(sizeof(T) == 0, "Rejects cannot be instantiated");
};

Rejects<int> make();

struct Fine {
    int x;
};
