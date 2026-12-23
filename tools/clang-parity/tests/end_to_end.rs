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
mod common;

use autocxx_clang_parity::compare::Tally;
use autocxx_clang_parity::records;
use autocxx_clang_parity::{request, run, selection, Outcome};
use autocxx_engine::{BuilderContext, RebuildDependencyRecorder};
use common::{Case, CASES};
use libtest_mimic::{Arguments, Failed, Trial};

struct Context;

impl BuilderContext for Context {
    fn get_dependency_recorder() -> Option<Box<dyn RebuildDependencyRecorder>> {
        None
    }
}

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
            Outcome::EngineReadNothing => return Err("the engine read nothing".into()),
            Outcome::UnstableState => return Err("the extractor's state did not settle".into()),
            Outcome::Failed(e) => return Err(e.into()),
        }
    }
    save(case, &records, clang, &units)?;
    common::check_expectations(case, &tally).map_err(Into::into)
}

/// Where `AUTOCXX_PARITY_SAVE` names a directory, writes the case's records
/// and the extractor's response there, for the offline tests.
fn save(case: &Case, records: &str, clang: &Clang, units: &[records::Unit]) -> Result<(), Failed> {
    let Some(root) = std::env::var_os("AUTOCXX_PARITY_SAVE") else {
        return Ok(());
    };
    let [unit] = units else {
        return Err(format!("{} units where one was expected", units.len()).into());
    };
    let input = unit.input.as_ref().ok_or("no input record")?;
    let bytes = clang.response_bytes(&request(input, &selection(unit, input)))?;
    let dir = Path::new(&root).join(case.name);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("records.tsv"), records)?;
    std::fs::write(dir.join("response.json"), bytes)?;
    Ok(())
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
    autocxx_engine::Builder::<Context>::new(&rs, [dir])
        .custom_gendir(dir.join("gen"))
        .build_listing_files()
        .map_err(|e| format!("{e:?}"))?;
    let all = std::fs::read_to_string(records_file())?;
    // Cases run at once, each writing its unit to the one file: this case's
    // unit is the one whose input searched this case's directory.
    let search = format!("-I{}", dir.display());
    let units: Vec<String> = all
        .lines()
        .filter(|l| l.split('\t').nth(1) == Some("input"))
        .filter(|l| input_args(l).contains(&search))
        .filter_map(unit_of)
        .collect();
    let mut mine = String::new();
    for line in all
        .lines()
        .filter(|l| unit_of(l).is_some_and(|u| units.contains(&u)))
    {
        mine.push_str(line);
        mine.push('\n');
    }
    Ok(mine)
}

fn input_args(line: &str) -> Vec<String> {
    line.split('\t')
        .nth(2)
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|v| {
            v.get("args")?.as_array().map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn unit_of(line: &str) -> Option<String> {
    let json = line.split('\t').nth(2)?;
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("unit")?.as_str().map(str::to_string)
}

fn records_file() -> PathBuf {
    std::env::var_os("AUTOCXX_CLANG_PARITY").map_or_else(PathBuf::new, PathBuf::from)
}
