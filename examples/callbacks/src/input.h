// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <cstdint>
#include <functional>

namespace events {

inline void for_each_reading(const std::function<void(int32_t)>& visit) {
  visit(12);
  visit(17);
  visit(9);
}

typedef int32_t (*Transform)(int32_t);

// Sums 1 to 4, each through `transform` unless it is null.
inline int32_t sum_transformed(Transform transform) {
  int32_t sum = 0;
  for (int32_t i = 1; i <= 4; ++i) {
    sum += transform ? transform(i) : i;
  }
  return sum;
}

// A C-style callback: C++ hands `user` back on every call.
inline void walk(int32_t from, int32_t to, void (*visit)(int32_t, void*),
                 void* user) {
  for (int32_t i = from; i <= to; ++i) {
    visit(i, user);
  }
}

// One alarm subscriber, kept until `unsubscribe`, which calls `release`.
// Single-threaded: a library calling back from several threads must not
// call `release` while a call through `on_alarm` is starting or running.
struct Subscriber {
  void (*on_alarm)(int32_t, void*);
  void* user;
  void (*release)(void*);
};

inline Subscriber& subscriber() {
  static Subscriber s = {nullptr, nullptr, nullptr};
  return s;
}

inline void unsubscribe() {
  const Subscriber old = subscriber();
  subscriber() = Subscriber{nullptr, nullptr, nullptr};
  if (old.release) {
    old.release(old.user);
  }
}

inline void subscribe(void (*on_alarm)(int32_t, void*), void* user,
                      void (*release)(void*)) {
  unsubscribe();
  subscriber() = Subscriber{on_alarm, user, release};
}

inline void raise_alarm(int32_t level) {
  const Subscriber s = subscriber();
  if (s.on_alarm) {
    s.on_alarm(level, s.user);
  }
}

inline std::function<int32_t(int32_t)> make_adder(int32_t base) {
  return [base](int32_t v) { return base + v; };
}

} // namespace events
