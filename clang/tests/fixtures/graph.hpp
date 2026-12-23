// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

struct Fwd;
struct Later;
using U1 = unsigned long;
typedef unsigned long U2;
struct Pair {
    U1 a;
    U2 b;
};
struct Node {
    Node *next;
    Fwd *fwd;
    Later *later;
    Pair pair;
};
struct Later {
    int v;
};
struct Unrelated {
    int z;
};
void unrelated_fn(Unrelated);
