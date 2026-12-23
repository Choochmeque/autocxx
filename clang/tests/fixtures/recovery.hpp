// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

// Two errors Clang recovers from: an unknown field type and a bad body.
struct Broken {
    UnknownType field;
    int ok;
};

inline int unrelated() { return undeclared_name; }

struct Clean {
    int x;
};
