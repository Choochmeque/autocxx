// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

// Resolving the exception specification of `f` completes `X<int>`, which
// the graph reaches only through a pointer.
template <class T> struct X {
    int n;
};

template <class T> struct A {
    X<T> *x;
    void f() noexcept(sizeof(X<T>) > 0);
};
