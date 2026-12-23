// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.


#pragma once

namespace inh {

struct Plain {
    int pub_field;
    void pub_fn();
    static int pub_static;
    enum Colour { Red, Green };
    using Alias = int;

protected:
    int prot_field;
    void prot_fn();

private:
    int priv_field;
    void priv_fn();
};

struct PubD : public Plain {};
struct ProtD : protected Plain {};
struct PrivD : private Plain {};
struct Grand : PubD {};

struct Widen : Plain {
    using Plain::prot_fn;
    using Plain::prot_field;
};

struct Narrow : Plain {
private:
    using Plain::pub_fn;
};

struct Outer {
    struct In {
        void f();
        void f(int);
    };
};

struct FromNested : Outer::In {
    using Outer::In::f;
    void f(double);
};

struct Shared {
    static int count;
    static void bump();
    int value;
};
struct Left : Shared {};
struct Right : Shared {};
struct Both : Left, Right {};

struct Hider : Plain {
    void pub_fn(int);
};

struct VBase {
    int v;
    void vf();
};
struct VL : virtual VBase {};
struct VR : virtual VBase {};
struct Diamond : VL, VR {};

struct Ctors {
    Ctors(int);
    Ctors(double);

protected:
    Ctors(char);
};
struct Inheriting : Ctors {
    using Ctors::Ctors;
    Inheriting(double);
};

template <class T>
struct TBase {
    T item;
    T get() const;
};
struct FromTemplate : TBase<int> {};

} // namespace inh
