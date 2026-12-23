// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Compares the header facts the engine read from bindgen with the facts the
//! `autocxx-clang` extractor reports for the same input.
//!
//! The engine writes its facts where `AUTOCXX_CLANG_PARITY` names a file,
//! with the header text and clang arguments it gave bindgen. [`run`] hands
//! exactly that input to the extractor, translates both answers into one
//! form ([`facts`]) and gives every fact a [`compare::Verdict`].

pub mod compare;
pub mod facts;
pub mod records;
pub mod ty;

use autocxx_clang::{Clang, Closure, DependencyMode, Error, Refusal, Request, TranslationUnit};

use crate::compare::Tally;
use crate::facts::{clang_facts, engine_facts, Context};
use crate::records::{Input, Unit};

/// What became of one unit.
#[derive(Debug)]
pub enum Outcome {
    Compared,
    /// No directive selected anything to report.
    NothingSelected,
    /// bindgen gave the engine nothing to read, as for a fixture that
    /// expects the parse to fail.
    EngineReadNothing,
    /// The extractor refused the unit because Clang's state did not settle
    /// while it read the facts.
    UnstableState,
    /// The extractor gave no graph: the error, as it describes itself.
    Failed(String),
}

/// The request that parses exactly what bindgen parsed for `input`,
/// selecting `select`.
#[must_use]
pub fn request(input: &Input, select: &[String]) -> Request {
    let mut request = Request::header_contents(&input.header_name, &input.header)
        .args(input.args.iter().cloned())
        .closure(Closure::Selected)
        .dependencies(DependencyMode::None)
        .allow_partial()
        .allow_unmatched();
    for file in &input.files {
        request = request.file(&file.name, &file.contents);
    }
    for name in select {
        request = request.select(name);
    }
    request
}

/// What the extractor is asked to select: what the directives named, or
/// where they asked for everything, every declaration the engine read.
#[must_use]
pub fn selection(unit: &Unit, input: &Input) -> Vec<String> {
    if !input.generate_all {
        // The engine binds the free operators of the classes selected as
        // their methods, which no directive names.
        let mut select = input.select.clone();
        select.extend(
            unit.entities
                .iter()
                .filter(|e| e.get("class").is_none_or(serde_json::Value::is_null))
                .filter_map(|e| e.get("cpp").and_then(serde_json::Value::as_str))
                .filter(|name| {
                    name.rsplit("::")
                        .next()
                        .is_some_and(|n| n.starts_with("operator"))
                })
                .map(str::to_string),
        );
        select.sort();
        select.dedup();
        return select;
    }
    let mut names: Vec<String> = unit
        .entities
        .iter()
        .filter(|e| {
            e.get("kind")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|k| matches!(k, "record" | "enum" | "typedef" | "function"))
        })
        .filter_map(|e| e.get("cpp").and_then(serde_json::Value::as_str))
        .filter(|name| !facts::scaffolding(name))
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Runs the extractor on one unit's input and compares its answer with the
/// engine's records.
pub fn run(clang: &Clang, unit: &Unit, tally: &mut Tally) -> Outcome {
    let Some(input) = &unit.input else {
        return Outcome::Failed("no input record".into());
    };
    if unit.entities.is_empty() && unit.special_members.is_empty() {
        return Outcome::EngineReadNothing;
    }
    let select = selection(unit, input);
    if select.is_empty() {
        return Outcome::NothingSelected;
    }
    match clang.extract(&request(input, &select)) {
        Ok(tu) => {
            compare_unit(&tu, unit, &input.args, tally);
            Outcome::Compared
        }
        Err(Error::Partial(tu) | Error::UnmatchedSelectors { unit: tu, .. }) => {
            compare_unit(&tu, unit, &input.args, tally);
            Outcome::Compared
        }
        Err(Error::Refused {
            refusal: Refusal::UnstableState,
            ..
        }) => Outcome::UnstableState,
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// Compares one extracted graph, parsed with `args`, with one unit's engine
/// records.
pub fn compare_unit(tu: &TranslationUnit, unit: &Unit, args: &[String], tally: &mut Tally) {
    let cx = Context::of(tu, args);
    let clang = clang_facts(tu, &cx);
    let mut engine = engine_facts(&unit.entities, &unit.special_members, &unit.inherited, &cx);
    // What `block!` kept out stands as refused.
    for name in &unit
        .input
        .as_ref()
        .map(|i| i.blocked.clone())
        .unwrap_or_default()
    {
        let mut e = facts::Entity::default();
        e.facts.insert("kind".into(), "ignored".into());
        e.facts.insert("ignored.why".into(), "block!".into());
        engine.insert(format!("ignored {}", cx.name(name)), e);
    }
    tally.compare(&unit.id, &engine, &clang);
}
