// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A warning from the generated header where it is compiled at an older C++
//! standard than the headers were parsed at.
//!
//! The bindings describe the declarations clang saw at the parse standard, and
//! a header can declare different things at another one. Never an error, even
//! where warnings are: cl.exe defaults to C++14 and the parse to C++17, and
//! many builds which differ that way bind nothing the difference touches.
//!
//! `_MSVC_LANG` before `__cplusplus`, because cl.exe reports the latter as
//! `199711L` whatever `/std:` says unless `/Zc:__cplusplus` is passed.

use std::fmt::Write as _;

/// Defined by a build which compiles at an older standard knowingly.
pub const IGNORE_MISMATCH_MACRO: &str = "AUTOCXX_IGNORE_CPP_STANDARD_MISMATCH";

/// `__cplusplus` for each standard, oldest first.
const STANDARDS: &[(u32, &str)] = &[
    (199711, "C++98"),
    (201103, "C++11"),
    (201402, "C++14"),
    (201703, "C++17"),
    (202002, "C++20"),
    (202302, "C++23"),
];

/// The name of the standard whose `__cplusplus` is `value`, or a description
/// of one this does not list, such as a draft.
fn standard_name(value: u32) -> String {
    if let Some((_, name)) = STANDARDS.iter().find(|(v, _)| *v == value) {
        return name.to_string();
    }
    match STANDARDS.iter().rev().find(|(v, _)| *v < value) {
        Some((_, name)) => format!("a standard after {name}"),
        None => "a standard before C++98".to_string(),
    }
}

/// The preprocessor condition that the standard being compiled at is older
/// than `value`. Written out rather than through a macro: `defined` produced
/// by a macro expansion is not portable.
fn compiled_below(value: u32) -> String {
    format!(
        "((defined(_MSVC_LANG) && _MSVC_LANG < {value}L) || \
         (!defined(_MSVC_LANG) && __cplusplus < {value}L))"
    )
}

/// `#pragma message`, which every compiler prints and none turns into an
/// error under `-Werror` or `/WX`: clang reports it as a warning, gcc as a
/// note and cl.exe as plain output. `#pragma GCC warning` would be an error
/// under gcc's `-Werror`.
fn report(text: &str) -> String {
    format!("#pragma message(\"{text}\")\n")
}

/// The check for headers parsed with `__cplusplus` equal to `parse_cplusplus`.
pub fn standard_check(parse_cplusplus: u32) -> String {
    let parsed = standard_name(parse_cplusplus);
    let message = |compiled: &str| {
        format!(
            "autocxx: these bindings were generated from headers parsed as {parsed} \
             (__cplusplus {parse_cplusplus}L), but this file is being compiled as \
             {compiled}, where the headers may declare different things. Parse and \
             compile at the same standard: Builder::extra_clang_args sets the \
             parse standard and cc::Build::std the compile standard. Define \
             {IGNORE_MISMATCH_MACRO} to silence this."
        )
    };
    let mut check = format!(
        "#if !defined({IGNORE_MISMATCH_MACRO}) && {}\n",
        compiled_below(parse_cplusplus)
    );
    let mut first = true;
    for (value, name) in STANDARDS.iter().rev().filter(|(v, _)| *v < parse_cplusplus) {
        let _ = writeln!(
            check,
            "#{} !{}",
            if first { "if" } else { "elif" },
            compiled_below(*value)
        );
        check.push_str(&report(&message(name)));
        first = false;
    }
    if !first {
        check.push_str("#else\n");
    }
    check.push_str(&report(&message("a standard before C++98")));
    if !first {
        check.push_str("#endif\n");
    }
    check.push_str("#endif\n");
    check
}

#[cfg(test)]
mod tests {
    use super::standard_check;

    #[test]
    fn the_check_compares_against_the_parse_standard() {
        for (value, name) in [(201402, "C++14"), (201703, "C++17"), (202002, "C++20")] {
            let check = standard_check(value);
            assert!(
                check.starts_with(&format!(
                    "#if !defined(AUTOCXX_IGNORE_CPP_STANDARD_MISMATCH) && \
                     ((defined(_MSVC_LANG) && _MSVC_LANG < {value}L) || \
                     (!defined(_MSVC_LANG) && __cplusplus < {value}L))\n"
                )),
                "{check}"
            );
            assert!(
                check.contains(&format!("parsed as {name} (__cplusplus {value}L)")),
                "{check}"
            );
        }
    }

    #[test]
    fn each_older_standard_is_named() {
        let check = standard_check(202002);
        for name in ["C++17", "C++14", "C++11", "C++98"] {
            assert!(
                check.contains(&format!("being compiled as {name},")),
                "{name}: {check}"
            );
        }
        assert!(!check.contains("being compiled as C++20,"));
    }

    #[test]
    fn an_unlisted_value_is_named_after_the_standard_below_it() {
        // clang's value for a standard still in draft.
        let check = standard_check(202400);
        assert!(check.contains("parsed as a standard after C++23 (__cplusplus 202400L)"));
        assert!(check.contains("being compiled as C++23,"));
    }
}
