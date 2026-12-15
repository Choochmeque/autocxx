// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <cstdint>
#include <stdexcept>
#include <string>

namespace config {

// Thrown with the position of the first character that is not a digit.
class ParseError : public std::runtime_error {
public:
  ParseError(const std::string& text, uint32_t column)
      : std::runtime_error("not a number: " + text), column_(column) {}
  uint32_t column() const { return column_; }

private:
  uint32_t column_;
};

inline uint32_t parse_port(const std::string& text) {
  if (text.empty()) {
    throw std::invalid_argument("empty port");
  }
  uint32_t port = 0;
  for (std::string::size_type i = 0; i < text.size(); ++i) {
    const char c = text[i];
    if (c < '0' || c > '9') {
      throw ParseError(text, static_cast<uint32_t>(i));
    }
    port = port * 10u + static_cast<uint32_t>(c - '0');
    if (port > 65535u) {
      throw std::out_of_range("port above 65535: " + text);
    }
  }
  return port;
}

class Connection {
public:
  // Refuses the reserved port 0.
  explicit Connection(uint32_t port) : port_(port) {
    if (port == 0u) {
      throw std::invalid_argument("port 0 is reserved");
    }
  }
  uint32_t port() const { return port_; }
  void send(const std::string& message) const {
    if (message.empty()) {
      throw 404;
    }
  }

private:
  uint32_t port_;
};

} // namespace config
