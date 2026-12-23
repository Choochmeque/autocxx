// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The file the engine writes where `AUTOCXX_CLANG_PARITY` names one: lines
//! of site, kind and a JSON object, separated by tabs.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// A file the parse read from an include directory, as it was then.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub contents: String,
}

/// What bindgen parsed for one unit.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Input {
    pub header_name: String,
    pub header: String,
    pub args: Vec<String>,
    pub select: Vec<String>,
    pub generate_all: bool,
    #[serde(default)]
    pub blocked: Vec<String>,
    #[serde(default)]
    pub files: Vec<File>,
}

/// Every record of one engine generation.
#[derive(Debug, Clone, Default)]
pub struct Unit {
    pub id: String,
    pub input: Option<Input>,
    pub entities: Vec<Value>,
    pub special_members: Vec<Value>,
    pub inherited: Vec<Value>,
}

/// Reads the records, grouped by unit in the order units first appear.
///
/// # Errors
///
/// Returns the line number and reason of the first line which is no record.
pub fn read(text: &str) -> Result<Vec<Unit>, String> {
    let mut order: Vec<String> = Vec::new();
    let mut units: BTreeMap<String, Unit> = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(_site), Some(kind), Some(json)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("line {}: not three fields", n + 1));
        };
        let value: Value =
            serde_json::from_str(json).map_err(|e| format!("line {}: {e}", n + 1))?;
        let Some(id) = value
            .get("unit")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return Err(format!("line {}: no unit", n + 1));
        };
        let unit = units.entry(id.clone()).or_insert_with(|| {
            order.push(id.clone());
            Unit {
                id: id.clone(),
                ..Unit::default()
            }
        });
        match kind {
            "input" => {
                unit.input = Some(
                    serde_json::from_value(value).map_err(|e| format!("line {}: {e}", n + 1))?,
                );
            }
            "entity" => unit.entities.push(value),
            "special_members" => unit.special_members.push(value),
            "inherited" => unit.inherited.push(value),
            other => return Err(format!("line {}: unknown kind {other}", n + 1)),
        }
    }
    Ok(order
        .into_iter()
        .filter_map(|id| units.remove(&id))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn records_are_grouped_by_unit() {
        let text = concat!(
            "a.rs:1:1\tinput\t{\"unit\":\"1-0\",\"header_name\":\"h.hpp\",\"header\":\"x\",\"args\":[],\"select\":[\"A\"],\"generate_all\":false}\n",
            "b.rs:2:2\tentity\t{\"unit\":\"1-0\",\"kind\":\"record\",\"cpp\":\"A\"}\n",
            "a.rs:1:1\tinput\t{\"unit\":\"1-1\",\"header_name\":\"h.hpp\",\"header\":\"y\",\"args\":[],\"select\":[],\"generate_all\":true}\n",
            "c.rs:3:3\tspecial_members\t{\"unit\":\"1-0\",\"cpp\":\"A\"}\n",
        );
        let units = read(text).expect("records");
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].id, "1-0");
        assert_eq!(units[0].entities.len(), 1);
        assert_eq!(units[0].special_members.len(), 1);
        assert_eq!(units[0].input.as_ref().map(|i| i.select.len()), Some(1));
        assert!(units[1].input.as_ref().is_some_and(|i| i.generate_all));
    }

    #[test]
    fn a_line_with_no_unit_is_refused() {
        assert!(read("s\tentity\t{}\n").is_err());
        assert!(read("only one field\n").is_err());
    }
}
