// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <cstdint>
#include <list>
#include <map>
#include <set>
#include <string>
#include <utility>

namespace shop {

// Item name to units in stock.
using Stock = std::map<std::string, uint32_t>;

inline Stock opening_stock() {
  Stock stock;
  stock["apples"] = 3;
  stock["pears"] = 5;
  stock["plums"] = 0;
  return stock;
}

inline uint32_t total_units(const Stock& stock) {
  uint32_t total = 0;
  for (const auto& entry : stock) {
    total += entry.second;
  }
  return total;
}

// The item with the most units, and how many; ("", 0) for an empty stock.
inline std::pair<std::string, uint32_t> best_stocked(const Stock& stock) {
  std::pair<std::string, uint32_t> best("", 0);
  bool first = true;
  for (const auto& entry : stock) {
    if (first || entry.second > best.second) {
      best = entry;
      first = false;
    }
  }
  return best;
}

class Shop {
public:
  Shop() : tags_{"fruit", "local"}, deliveries_{3, 7} {
    orders_.emplace(1u, "apples");
    orders_.emplace(2u, "pears");
    orders_.emplace(1u, "plums");
  }
  const std::set<std::string>& tags() const { return tags_; }
  std::set<std::string>& edit_tags() { return tags_; }
  // Customer number to each item the customer ordered.
  const std::multimap<uint32_t, std::string>& orders() const {
    return orders_;
  }
  // Days until each expected delivery.
  std::list<uint32_t>& deliveries() { return deliveries_; }

private:
  std::set<std::string> tags_;
  std::multimap<uint32_t, std::string> orders_;
  std::list<uint32_t> deliveries_;
};

} // namespace shop
