// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <cstdint>
#include <string>

namespace thermo {

enum class Level : uint8_t { Off = 0, Low = 1, High = 2 };

// Flags, combined with `|`.
enum Feature : uint32_t {
  None = 0,
  Fan = 1u << 0,
  Heat = 1u << 1,
  Timer = 1u << 2,
};

class Thermostat {
public:
  explicit Thermostat(int32_t target, Level level = Level::Low)
      : target_(target), level_(level), features_(None) {}
  int32_t target() const { return target_; }
  // Raises the target by one degree unless told otherwise.
  int32_t raise(int32_t degrees = 1) {
    target_ += degrees;
    return target_;
  }
  Level level() const { return level_; }
  void set_level(Level level) { level_ = level; }
  void enable(Feature features) {
    features_ = static_cast<Feature>(features_ | features);
  }
  Feature features() const { return features_; }

private:
  int32_t target_;
  Level level_;
  Feature features_;
};

inline std::string describe(int32_t degrees, const std::string& unit = "C",
                            bool verbose = false) {
  const std::string text = std::to_string(degrees) + " " + unit;
  return verbose ? "target temperature " + text : text;
}

} // namespace thermo
