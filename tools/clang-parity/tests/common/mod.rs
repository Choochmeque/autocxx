// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The headers both the end-to-end and the offline tests compare, and what
//! each must find.

use autocxx_clang_parity::compare::{Tally, Verdict};

/// A header, its directives and the findings it must have, as
/// `(entity, fact, verdict)`.
pub struct Case {
    pub name: &'static str,
    pub header: &'static str,
    pub directives: &'static str,
    pub expect: &'static [(&'static str, &'static str, Verdict)],
}

pub const CASES: &[Case] = &[
    Case {
        name: "layout_and_fields",
        header: "#include <cstdint>\nstruct A { int x; double y; uint8_t z; };\n",
        directives: "generate_pod!(\"A\")",
        expect: &[
            ("record A", "record.size", Verdict::Same),
            ("record A", "record.align", Verdict::Same),
            ("record A", "record.fields", Verdict::Same),
            ("record A", "record.field_type.z", Verdict::Same),
            ("record A", "record.field_offset.y", Verdict::AbsentByDesign),
        ],
    },
    Case {
        name: "method_qualifiers",
        header: "class B {\npublic:\n  virtual ~B();\n  int get() const;\n  virtual void run() = 0;\n  static B* make(int);\n  void set(int) noexcept;\n};\n",
        directives: "generate!(\"B\")",
        expect: &[
            ("fn B::get() const", "method.const", Verdict::Same),
            ("fn B::get() const", "function.return", Verdict::Same),
            ("fn B::run()", "method.pure", Verdict::Same),
            ("fn B::make(i32)", "method.static", Verdict::Same),
            ("fn B::set(i32)", "exception.kind", Verdict::Same),
            ("fn B::set(i32)", "access", Verdict::Same),
        ],
    },
    Case {
        name: "enum_values",
        header: "enum class E : unsigned short { a = 1, b = 40000 };\nenum F { m = -1, n };\n",
        directives: "generate!(\"E\") generate!(\"F\")",
        expect: &[
            ("enum E", "enum.underlying", Verdict::Same),
            ("enum E", "enum.enumerators", Verdict::Same),
            ("enum E", "enum.scoped", Verdict::Same),
            ("enum F", "enum.enumerators", Verdict::Same),
        ],
    },
    Case {
        name: "bases_and_references",
        header: "namespace ns { struct Base { int b; }; struct D : public Base { void take(const Base&, Base&&); }; }\n",
        directives: "generate!(\"ns::D\")",
        expect: &[
            ("record ns::D", "record.bases", Verdict::Same),
            (
                "fn ns::D::take(&(const ns::Base), &&(ns::Base))",
                "function.params",
                Verdict::Same,
            ),
        ],
    },
    Case {
        name: "special_members",
        header: "struct S { S(const S&) = delete; S(S&&); int x; };\nstruct I { int x; };\n",
        directives: "generate!(\"S\") generate_pod!(\"I\")",
        expect: &[
            ("special S", "special.move_constructor", Verdict::Same),
            ("special S", "special.const_copy_constructor", Verdict::Same),
            ("special S", "special.default_constructor", Verdict::Same),
            ("special I", "special.default_constructor", Verdict::Same),
            ("special I", "special.move_constructor", Verdict::Same),
        ],
    },
    Case {
        name: "inherited_members",
        header: "struct A { void f(); int g(); };\nstruct B : A { int g(); };\nstruct C : B {};\n",
        directives: "generate!(\"A\") generate!(\"B\") generate!(\"C\")",
        expect: &[
            ("inherited B::f", "inherited.state", Verdict::Same),
            ("inherited B::f", "inherited.from", Verdict::Same),
            ("inherited B::g", "inherited.state", Verdict::Same),
            ("inherited C::f", "inherited.path", Verdict::Same),
            ("inherited C::g", "inherited.from", Verdict::Same),
        ],
    },
    Case {
        name: "default_template_arguments",
        header: "#include <memory>\nstruct P { int x; };\nstd::unique_ptr<P> make_p();\n",
        directives: "generate!(\"P\") generate!(\"make_p\")",
        expect: &[("fn make_p()", "function.return", Verdict::Same)],
    },
    Case {
        name: "operators",
        header: "struct Q { int v; bool operator==(const Q&) const; Q operator+(int) const; };\n",
        directives: "generate!(\"Q\")",
        expect: &[
            ("fn Q::operator==(&(const Q)) const", "function.return", Verdict::Same),
            ("fn Q::operator+(i32) const", "function.return", Verdict::Same),
        ],
    },
];

/// The expectations of `case` that `tally` does not meet, with every entity
/// it holds; `Ok` where it meets them all.
pub fn check_expectations(case: &Case, tally: &Tally) -> Result<(), String> {
    let wrong: Vec<String> = case
        .expect
        .iter()
        .filter_map(|(entity, fact, verdict)| {
            let got = tally
                .findings
                .iter()
                .find(|f| f.entity == *entity && f.fact == *fact);
            (got.map(|f| f.verdict) != Some(*verdict))
                .then(|| format!("{entity} {fact}: expected {verdict:?}, got {got:?}"))
        })
        .collect();
    if wrong.is_empty() {
        return Ok(());
    }
    let keys: Vec<&str> = tally.findings.iter().map(|f| f.entity.as_str()).collect();
    Err(format!("{}\nentities: {keys:?}", wrong.join("\n")))
}
