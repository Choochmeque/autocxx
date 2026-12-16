// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

#pragma once

#include <cstddef>
#include <cstdint>
#include <ostream>
#include <sstream>
#include <string>
#include <vector>

struct Vec2 {
    double x;
    double y;

    Vec2 operator+(const Vec2& o) const { return Vec2{x + o.x, y + o.y}; }
    Vec2 operator-(const Vec2& o) const { return Vec2{x - o.x, y - o.y}; }
    Vec2 operator-() const { return Vec2{-x, -y}; }
    Vec2& operator+=(const Vec2& o) {
        x += o.x;
        y += o.y;
        return *this;
    }
    friend Vec2 operator*(double k, const Vec2& v) { return Vec2{k * v.x, k * v.y}; }
    friend std::ostream& operator<<(std::ostream& os, const Vec2& v) {
        return os << '(' << v.x << ", " << v.y << ')';
    }
};

class Polygon {
public:
    Polygon() {}
    Polygon& operator<<(const Vec2& corner) {
        corners.push_back(corner);
        return *this;
    }
    Vec2& operator[](uint32_t i) { return corners[i]; }
    uint32_t size() const { return static_cast<uint32_t>(corners.size()); }
    Polygon& operator++() {
        for (Vec2& corner : corners) {
            corner += Vec2{1.0, 1.0};
        }
        return *this;
    }
    friend std::ostream& operator<<(std::ostream& os, const Polygon& p) {
        os << '[';
        for (std::size_t i = 0; i < p.corners.size(); ++i) {
            os << (i == 0 ? "" : " ") << p.corners[i];
        }
        return os << ']';
    }

private:
    std::vector<Vec2> corners;
};

// Collects what is written to it, for Rust to read back.
class Text {
public:
    Text() {}
    Text(const Text&) = delete;
    std::ostream& stream() { return out; }
    std::string str() const { return out.str(); }

private:
    std::ostringstream out;
};
