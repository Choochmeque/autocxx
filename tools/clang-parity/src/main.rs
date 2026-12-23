// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! `autocxx-clang-parity <records> <out dir> [jobs]`: runs the extractor
//! named by `AUTOCXX_CLANG_PATH` on every unit of the engine's records and
//! writes `summary.tsv`, `findings.tsv` and `units.tsv` to the directory.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use autocxx_clang::{Clang, Executable};
use autocxx_clang_parity::compare::{Tally, Verdict};
use autocxx_clang_parity::facts::{ABSENT_BY_DESIGN, ABSENT_VALUES};
use autocxx_clang_parity::records::{self, Unit};
use autocxx_clang_parity::{run, Outcome};
use serde_json::json;

fn main() -> ExitCode {
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("autocxx-clang-parity: {e}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let (Some(records), Some(out)) = (args.next(), args.next()) else {
        return Err("usage: autocxx-clang-parity <records> <out dir> [jobs]".into());
    };
    let jobs: usize = args
        .next()
        .and_then(|j| j.to_str().and_then(|j| j.parse().ok()))
        .unwrap_or(4);
    let out = PathBuf::from(out);
    let records = PathBuf::from(records);
    let text =
        std::fs::read_to_string(&records).map_err(|e| format!("{}: {e}", records.display()))?;
    let units = records::read(&text)?;
    let clang = Clang::new(Executable::locate(None).map_err(|e| e.to_string())?);
    let chunk = units.len().div_ceil(jobs.max(1)).max(1);
    let results: Vec<(Tally, Vec<(String, String)>)> = std::thread::scope(|s| {
        // Every thread starts before the first is joined.
        let mut handles = Vec::new();
        for part in units.chunks(chunk) {
            handles.push(s.spawn(|| run_part(&clang, part)));
        }
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .map_err(|_| "a comparing thread panicked".to_string())
            })
            .collect::<Result<_, _>>()
    })?;
    let mut tally = Tally::default();
    let mut outcomes = Vec::new();
    for (t, o) in results {
        tally.merge(t);
        outcomes.extend(o);
    }
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut outcome_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, o) in &outcomes {
        *outcome_counts
            .entry(o.split(':').next().unwrap_or(o).to_string())
            .or_default() += 1;
    }
    let summary = summary(&tally, &outcome_counts).map_err(|e| e.to_string())?;
    let mut findings = String::new();
    for f in tally.findings.iter().filter(|f| f.verdict != Verdict::Same) {
        let text = json!({
            "entity": f.entity, "fact": f.fact, "engine": f.engine, "clang": f.clang,
        });
        writeln!(findings, "{}\t{}\t{text}", f.unit, f.verdict.name())
            .map_err(|e| e.to_string())?;
    }
    let mut units = String::new();
    for (u, o) in &outcomes {
        writeln!(units, "{u}\t{}", o.replace(['\n', '\t'], " ")).map_err(|e| e.to_string())?;
    }
    for (name, body) in [
        ("summary.tsv", summary),
        ("findings.tsv", findings),
        ("units.tsv", units),
    ] {
        let path = out.join(name);
        std::fs::write(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    print!("{}", tally.table());
    Ok(())
}

fn summary(tally: &Tally, outcomes: &BTreeMap<String, usize>) -> Result<String, std::fmt::Error> {
    let mut summary = tally.table();
    summary.push_str("\nunits\n");
    for (o, n) in outcomes {
        writeln!(summary, "{o}\t{n}")?;
    }
    summary.push_str("\nabsent by design\n");
    for (fact, side, why) in ABSENT_BY_DESIGN {
        writeln!(summary, "{fact}\t{side:?}\t{why}")?;
    }
    for (fact, side, value, why) in ABSENT_VALUES {
        writeln!(summary, "{fact} = {value}\t{side:?}\t{why}")?;
    }
    Ok(summary)
}

fn run_part(clang: &Clang, units: &[Unit]) -> (Tally, Vec<(String, String)>) {
    let mut tally = Tally::default();
    let outcomes = units
        .iter()
        .map(|unit| {
            let outcome = match run(clang, unit, &mut tally) {
                Outcome::Compared => "compared".to_string(),
                Outcome::NothingSelected => "nothing_selected".to_string(),
                Outcome::EngineReadNothing => "engine_read_nothing".to_string(),
                Outcome::UnstableState => "unstable_state".to_string(),
                Outcome::Failed(e) => format!("failed: {e}"),
            };
            (unit.id.clone(), outcome)
        })
        .collect();
    (tally, outcomes)
}
