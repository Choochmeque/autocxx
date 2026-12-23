// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.


#pragma once

namespace slots {

template <class T>
struct Alloc {};

template <class T, class A = Alloc<T>>
struct Vec {
    T *items;
};

template <class T, class... Rest>
struct Packed {};

struct NoCopy {
    NoCopy();
    NoCopy(const NoCopy &) = delete;
};

struct MoveOnly {
    MoveOnly(MoveOnly &&) = default;
    MoveOnly &operator=(MoveOnly &&) = default;
};

struct Plain {
    int value;
};

struct Uses {
    Vec<int> written_short;
    Vec<int, Alloc<int>> written_long;
    Vec<int, Alloc<char>> other_allocator;
    Packed<int, char> *packed;
};

} // namespace slots
