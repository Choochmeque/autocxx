// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The end-to-end cases compared from saved engine records and extractor
//! responses, with no extractor and no engine run: what tests the
//! translation of the extractor's answer. `AUTOCXX_PARITY_SAVE=tests/saved`
//! with `AUTOCXX_CLANG_PATH` set on the end-to-end test writes them again.

mod common;

use std::path::Path;

use autocxx_clang::TranslationUnit;
use autocxx_clang_parity::compare::Tally;
use autocxx_clang_parity::{compare_unit, records};
use common::CASES;

#[test]
fn saved_cases_meet_their_expectations() {
    let saved = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/saved");
    let mut failures = Vec::new();
    for case in CASES {
        let dir = saved.join(case.name);
        let records = std::fs::read_to_string(dir.join("records.tsv")).expect("saved records");
        let response = std::fs::read(dir.join("response.json")).expect("a saved response");
        let tu = TranslationUnit::from_response(&response).expect("a valid response");
        let units = records::read(&records).expect("records");
        let mut tally = Tally::default();
        for unit in &units {
            let input = unit.input.as_ref().expect("an input record");
            // Saved for the case as it stands: its header, and what its
            // directives select.
            let current = input
                .files
                .iter()
                .any(|f| f.contents.ends_with(case.header))
                && input
                    .select
                    .iter()
                    .all(|s| case.directives.contains(s.as_str()));
            if !current {
                failures.push(format!(
                    "{}: saved for another header or directives",
                    case.name
                ));
            }
            compare_unit(&tu, unit, &input.args, &mut tally);
        }
        if let Err(e) = common::check_expectations(case, &tally) {
            failures.push(format!("{}: {e}", case.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
