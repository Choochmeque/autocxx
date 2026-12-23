// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The engine writes its records for a few small headers, the extractor
//! named by `AUTOCXX_CLANG_PATH` parses the same input, and the facts every
//! binding reads compare equal. Without an extractor every test is reported
//! ignored, and a line says so: none of them passes without running.

use std::path::{Path, PathBuf};

use autocxx_clang::{Clang, Executable};
use autocxx_clang_parity::compare::{Tally, Verdict};
use autocxx_clang_parity::records;
use autocxx_clang_parity::{run, Outcome};
use autocxx_engine::{BuilderContext, RebuildDependencyRecorder};
use libtest_mimic::{Arguments, Failed, Trial};

struct Context;

impl BuilderContext for Context {
    fn get_dependency_recorder() -> Option<Box<dyn RebuildDependencyRecorder>> {
        None
    }
}

/// A header, its directives and the findings it must have, as
/// `(entity, fact, verdict)`.
struct Case {
    name: &'static str,
    header: &'static str,
    directives: &'static str,
    expect: &'static [(&'static str, &'static str, Verdict)],
}

const CASES: &[Case] = &[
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
];

fn main() {
    let clang = Executable::locate(None).map(Clang::new);
    if let Err(e) = &clang {
        println!("end-to-end parity tests not run: {e}");
    }
    let root = tempfile::tempdir().expect("a scratch directory");
    let records = root.path().join("records.tsv");
    // Read once, at the engine's first generation: set before any runs.
    std::env::set_var("AUTOCXX_CLANG_PARITY", &records);
    let trials = CASES
        .iter()
        .map(|case| {
            let clang = clang.as_ref().ok().cloned();
            let dir = root.path().join(case.name);
            let ignored = clang.is_none();
            Trial::test(case.name, move || {
                clang
                    .as_ref()
                    .map_or_else(|| Err("no extractor".into()), |c| check(c, case, &dir))
            })
            .with_ignored_flag(ignored)
        })
        .collect();
    let conclusion = libtest_mimic::run(&Arguments::from_args(), trials);
    drop(root);
    conclusion.exit();
}

fn check(clang: &Clang, case: &Case, dir: &Path) -> Result<(), Failed> {
    let records = generate(case, dir)?;
    let units = records::read(&records)?;
    let mut tally = Tally::default();
    for unit in &units {
        match run(clang, unit, &mut tally) {
            Outcome::Compared => {}
            Outcome::NothingSelected => return Err("nothing selected".into()),
            Outcome::Failed(e) => return Err(e.into()),
        }
    }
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
    Err(format!("{}\nentities: {keys:?}", wrong.join("\n")).into())
}

/// Runs the engine over the case and returns the records of its unit.
fn generate(case: &Case, dir: &Path) -> Result<String, Failed> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(
        dir.join("input.h"),
        format!("#pragma once\n{}", case.header),
    )?;
    let rs = dir.join("input.rs");
    std::fs::write(
        &rs,
        format!(
            "autocxx::include_cpp! {{ #include \"input.h\" safety!(unsafe_ffi) {} }}\nfn main() {{}}\n",
            case.directives
        ),
    )?;
    let records = records_file();
    let before = std::fs::read_to_string(&records).unwrap_or_default();
    autocxx_engine::Builder::<Context>::new(&rs, [dir])
        .custom_gendir(dir.join("gen"))
        .build_listing_files()
        .map_err(|e| format!("{e:?}"))?;
    let after = std::fs::read_to_string(&records)?;
    // Each unit's records are written on the thread which generated it, so
    // those of other cases are told apart by their unit.
    let mine: Vec<&str> = after
        .get(before.len()..)
        .unwrap_or_default()
        .lines()
        .collect();
    let units: Vec<String> = mine
        .iter()
        .filter(|l| l.split('\t').nth(1) == Some("input"))
        .filter_map(|l| unit_of(l))
        .collect();
    Ok(after
        .lines()
        .filter(|l| unit_of(l).is_some_and(|u| units.contains(&u)))
        .map(|l| format!("{l}\n"))
        .collect())
}

fn unit_of(line: &str) -> Option<String> {
    let json = line.split('\t').nth(2)?;
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("unit")?.as_str().map(str::to_string)
}

fn records_file() -> PathBuf {
    std::env::var_os("AUTOCXX_CLANG_PARITY").map_or_else(PathBuf::new, PathBuf::from)
}
