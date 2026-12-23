// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The client against fake extractors. Each test links this binary under a
//! new name next to a script of what the fake does; run under that name the
//! binary is the fake. No LLVM is needed, on any platform.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use autocxx_clang::model::{Answer, Dependencies, ParseStatus, Shape};
use autocxx_clang::{
    Clang, DependencyMode, Error, Executable, ExecutableSource, Refusal, Request, TranslationUnit,
};
use libtest_mimic::{Arguments, Failed, Trial};
use serde_json::{json, Value};

/// The file name prefix that turns this binary into a fake extractor.
const FAKE_PREFIX: &str = "fake-extractor";
/// Set for a fake's own child: it sleeps this many seconds holding the
/// pipes it inherited.
const LINGER_ENV: &str = "AUTOCXX_CLANG_FAKE_LINGER";

type TestResult = Result<(), Failed>;

fn main() {
    if let Some(code) = run_as_fake() {
        std::process::exit(code);
    }
    let tests = vec![
        Trial::test("missing_binary_from_caller", missing_binary_from_caller),
        Trial::test(
            "missing_binary_from_environment",
            missing_binary_from_environment,
        ),
        Trial::test(
            "empty_environment_names_nothing",
            empty_environment_names_nothing,
        ),
        Trial::test("binary_removed_after_locate", binary_removed_after_locate),
        Trial::test("hang_is_killed", hang_is_killed),
        Trial::test("grandchild_holding_pipes", grandchild_holding_pipes),
        Trial::test("unread_large_request", unread_large_request),
        Trial::test("crash_is_reported", crash_is_reported),
        Trial::test("unknown_exit_code", unknown_exit_code),
        Trial::test("garbage_output", garbage_output),
        Trial::test("protocol_mismatch", protocol_mismatch),
        Trial::test("unknown_kind_is_rejected", unknown_kind_is_rejected),
        Trial::test("unknown_key_is_rejected", unknown_key_is_rejected),
        Trial::test(
            "missing_answer_is_not_unresolved",
            missing_answer_is_not_unresolved,
        ),
        Trial::test("dangling_type_id", dangling_type_id),
        Trial::test("dangling_file_id", dangling_file_id),
        Trial::test("parent_cycle", parent_cycle),
        Trial::test("grandchild_ends_in_time", grandchild_ends_in_time),
        Trial::test("inherited_references", inherited_references),
        Trial::test("saved_response", saved_response),
        Trial::test("slots_and_defaults_checked", slots_and_defaults_checked),
        Trial::test("type_built_from_later_row", type_built_from_later_row),
        Trial::test("overload_set_disagrees", overload_set_disagrees),
        Trial::test(
            "status_and_exit_code_disagree",
            status_and_exit_code_disagree,
        ),
        Trial::test("driver_error", driver_error),
        Trial::test("fatal_error", fatal_error),
        Trial::test("refused_request", refused_request),
        Trial::test("partial_needs_permission", partial_needs_permission),
        Trial::test("unmatched_needs_permission", unmatched_needs_permission),
        Trial::test("timing_travels_on_stderr", timing_travels_on_stderr),
        Trial::test("requested_timing_missing", requested_timing_missing),
        Trial::test("request_as_sent", request_as_sent),
        Trial::test(
            "dependencies_missing_and_empty",
            dependencies_missing_and_empty,
        ),
        Trial::test("include_edges", include_edges),
        Trial::test("version_query", version_query),
        Trial::test("graph_is_typed", graph_is_typed),
        Trial::test("dump_brief", dump_brief),
        Trial::test("dump_edges", dump_edges),
    ];
    libtest_mimic::run(&Arguments::from_args(), tests).exit();
}

// ---- the fake ----

/// Runs the fake when this binary was started under a fake's name. The
/// script beside it holds one instruction per line. The name is the one it
/// was started by: on Linux `current_exe` resolves the link to this binary.
fn run_as_fake() -> Option<i32> {
    let exe = PathBuf::from(std::env::args_os().next()?);
    let stem = exe.file_stem()?.to_str()?;
    if !stem.starts_with(FAKE_PREFIX) {
        return None;
    }
    if let Some(secs) = std::env::var_os(LINGER_ENV) {
        let secs: u64 = secs.to_str()?.parse().ok()?;
        std::thread::sleep(Duration::from_secs(secs));
        return Some(0);
    }
    let script = fs::read_to_string(exe.with_extension("script")).ok()?;
    let mut stdin = Vec::new();
    let mut code = 0;
    for line in script.lines() {
        let (op, arg) = line.split_once(' ').unwrap_or((line, ""));
        match op {
            "read" => {
                if std::io::stdin().read_to_end(&mut stdin).is_err() {
                    return Some(90);
                }
            }
            "record" => {
                if fs::write(arg, &stdin).is_err() {
                    return Some(91);
                }
            }
            "stdout" => {
                let body = fs::read(arg).ok()?;
                if std::io::stdout().write_all(&body).is_err() {
                    return Some(92);
                }
            }
            "stderr" => eprintln!("{arg}"),
            "sleep" => std::thread::sleep(Duration::from_secs(arg.parse().ok()?)),
            "abort" => std::process::abort(),
            // A grandchild of the client that inherits every pipe.
            "linger" => {
                if std::process::Command::new(&exe)
                    .env(LINGER_ENV, arg)
                    .spawn()
                    .is_err()
                {
                    return Some(94);
                }
            }
            "exit" => code = arg.parse().ok()?,
            _ => return Some(93),
        }
    }
    Some(code)
}

/// A fake in its own directory, which is removed when the fake is dropped.
struct Fake {
    dir: tempfile::TempDir,
    exe: PathBuf,
}

impl Fake {
    /// `{dir}` in the script stands for the fake's directory, where `files`
    /// are written first.
    fn new(script: &[&str], files: &[(&str, &[u8])]) -> Result<Self, Failed> {
        let dir = tempfile::tempdir()?;
        for (name, body) in files {
            fs::write(dir.path().join(name), body)?;
        }
        let me = std::env::current_exe()?;
        let exe = dir
            .path()
            .join(format!("{FAKE_PREFIX}{}", std::env::consts::EXE_SUFFIX));
        // On unix a symbolic link: macOS kills a process now and then
        // when several hard links to one fresh binary start at once. On
        // Windows, where a symbolic link needs a privilege, a hard link,
        // and a copy across volumes.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&me, &exe)?;
        #[cfg(not(unix))]
        if fs::hard_link(&me, &exe).is_err() {
            fs::copy(&me, &exe)?;
        }
        let here = dir.path().display().to_string();
        let script: Vec<String> = script.iter().map(|l| l.replace("{dir}", &here)).collect();
        fs::write(exe.with_extension("script"), script.join("\n"))?;
        Ok(Self { dir, exe })
    }

    /// A fake that reads the request and answers with `response`.
    fn answering(response: &Value, code: i32, stderr: Option<&str>) -> Result<Self, Failed> {
        let body = serde_json::to_vec(response)?;
        let exit = format!("exit {code}");
        let line = stderr.map(|e| format!("stderr {e}"));
        let mut script = vec!["read", "stdout {dir}/response.json"];
        script.extend(line.as_deref());
        script.push(&exit);
        Self::new(&script, &[("response.json", &body)])
    }

    fn clang(&self) -> Result<Clang, Failed> {
        Ok(Clang::new(Executable::locate(Some(&self.exe))?).timeout(Duration::from_secs(30)))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

fn recorded(name: &str) -> Result<Value, Failed> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("responses")
        .join(name);
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn request() -> Request {
    Request::header("brief.hpp").select("A").select("Id")
}

/// Runs `request` against a fake answering `response` with exit `code`.
fn answer(
    response: &Value,
    code: i32,
    request: &Request,
) -> Result<Result<autocxx_clang::TranslationUnit, Error>, Failed> {
    let fake = Fake::answering(response, code, None)?;
    Ok(fake.clang()?.extract(request))
}

fn expect_err<T: std::fmt::Debug>(r: Result<T, Error>, what: &str) -> Result<Error, Failed> {
    match r {
        Ok(v) => Err(format!("expected {what}, got {v:?}").into()),
        Err(e) => Ok(e),
    }
}

fn check(cond: bool, what: impl std::fmt::Display) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(what.to_string().into())
    }
}

/// `value` at a JSON pointer, for editing a recorded response.
fn at<'a>(value: &'a mut Value, pointer: &str) -> Result<&'a mut Value, Failed> {
    value
        .pointer_mut(pointer)
        .ok_or_else(|| Failed::from(format!("no {pointer} in the recorded response")))
}

fn malformed(response: &Value) -> TestResult {
    let e = expect_err(answer(response, 0, &request())?, "a malformed response")?;
    check(
        matches!(e, Error::MalformedResponse { .. }),
        format!("{e:?}"),
    )
}

fn invalid_graph(response: &Value, needle: &str) -> TestResult {
    let e = expect_err(answer(response, 0, &request())?, "an invalid graph")?;
    match e {
        Error::InvalidGraph { reason } => check(reason.contains(needle), reason),
        other => Err(format!("{other:?}").into()),
    }
}

// ---- locating the executable ----

fn missing_binary_from_caller() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("no-such-extractor");
    match Executable::locate(Some(&missing)) {
        Err(Error::ExecutableNotFound { path, named_by }) => check(
            path == missing && named_by == ExecutableSource::Caller,
            path.display().to_string(),
        ),
        other => Err(format!("{other:?}").into()),
    }
}

fn missing_binary_from_environment() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("no-such-extractor");
    match Executable::from_env(Some(missing.clone().into_os_string())) {
        Err(Error::ExecutableNotFound { path, named_by }) => check(
            path == missing && named_by == ExecutableSource::Environment,
            path.display().to_string(),
        ),
        other => Err(format!("{other:?}").into()),
    }
}

fn empty_environment_names_nothing() -> TestResult {
    check(
        matches!(
            Executable::from_env(Some("".into())),
            Err(Error::NoExecutable)
        ) && matches!(Executable::from_env(None), Err(Error::NoExecutable)),
        "an empty or unset variable names no executable",
    )
}

fn binary_removed_after_locate() -> TestResult {
    let fake = Fake::new(&["exit 0"], &[])?;
    let clang = fake.clang()?;
    fs::remove_file(&fake.exe)?;
    let e = expect_err(clang.extract(&request()), "a missing executable")?;
    check(
        matches!(e, Error::ExecutableNotFound { .. }),
        format!("{e:?}"),
    )
}

// ---- the process ----

fn hang_is_killed() -> TestResult {
    let fake = Fake::new(&["sleep 60"], &[])?;
    let clang = fake.clang()?.timeout(Duration::from_secs(2));
    let start = Instant::now();
    let e = expect_err(clang.extract(&request()), "a timeout")?;
    check(matches!(e, Error::Timeout(_)), format!("{e:?}"))?;
    check(
        start.elapsed() < Duration::from_secs(30),
        format!("took {:?}", start.elapsed()),
    )
}

/// The deadline covers the whole exchange, not only the child's exit: a
/// grandchild that keeps the pipes open is killed with it, well before its
/// own 20 seconds. The bounds leave room for a loaded host.
fn grandchild_holding_pipes() -> TestResult {
    let fake = Fake::new(&["read", "linger 20", "exit 0"], &[])?;
    let clang = fake.clang()?.timeout(Duration::from_secs(2));
    let start = Instant::now();
    let e = expect_err(clang.extract(&request()), "a timeout")?;
    check(matches!(e, Error::Timeout(_)), format!("{e:?}"))?;
    check(
        start.elapsed() < Duration::from_secs(15),
        format!("took {:?}", start.elapsed()),
    )
}

/// A grandchild that closes the pipes before the deadline: the
/// extractor's own exit status is the answer.
fn grandchild_ends_in_time() -> TestResult {
    let fake = Fake::new(&["read", "linger 1", "exit 3"], &[])?;
    let clang = fake.clang()?.timeout(Duration::from_secs(20));
    let start = Instant::now();
    let e = expect_err(clang.extract(&request()), "a crash")?;
    check(
        matches!(e, Error::Crashed { code: Some(3), .. }),
        format!("{e:?}"),
    )?;
    check(
        start.elapsed() < Duration::from_secs(15),
        format!("took {:?}", start.elapsed()),
    )
}

/// A request larger than any pipe buffer, to a child that never reads it:
/// neither the writer nor the 60 second sleep holds the client.
fn unread_large_request() -> TestResult {
    let big = Request::header_contents("big.h", "x".repeat(8 << 20));
    let sleeper = Fake::new(&["sleep 60"], &[])?;
    let start = Instant::now();
    let e = expect_err(
        sleeper
            .clang()?
            .timeout(Duration::from_secs(2))
            .extract(&big),
        "a timeout",
    )?;
    check(matches!(e, Error::Timeout(_)), format!("{e:?}"))?;
    let quitter = Fake::new(&["exit 0"], &[])?;
    let e = expect_err(quitter.clang()?.extract(&big), "a malformed response")?;
    check(
        matches!(e, Error::MalformedResponse { .. }),
        format!("{e:?}"),
    )?;
    check(
        start.elapsed() < Duration::from_secs(30),
        format!("took {:?}", start.elapsed()),
    )
}

fn crash_is_reported() -> TestResult {
    let fake = Fake::new(&["read", "abort"], &[])?;
    let e = expect_err(fake.clang()?.extract(&request()), "a crash")?;
    check(matches!(e, Error::Crashed { .. }), format!("{e:?}"))
}

fn unknown_exit_code() -> TestResult {
    let fake = Fake::new(&["read", "exit 3"], &[])?;
    let e = expect_err(fake.clang()?.extract(&request()), "a crash")?;
    check(
        matches!(e, Error::Crashed { code: Some(3), .. }),
        format!("{e:?}"),
    )
}

fn garbage_output() -> TestResult {
    let fake = Fake::new(&["read", "exit 0"], &[])?;
    let e = expect_err(fake.clang()?.extract(&request()), "a malformed response")?;
    check(
        matches!(e, Error::MalformedResponse { .. }),
        format!("{e:?}"),
    )?;
    malformed(&json!("not a response"))
}

fn protocol_mismatch() -> TestResult {
    // Only the protocol is read from a response of another protocol.
    let e = expect_err(
        answer(&json!({"protocol": 2, "anything": []}), 0, &request())?,
        "a protocol mismatch",
    )?;
    check(
        matches!(
            e,
            Error::ProtocolMismatch {
                expected: 1,
                found: 2
            }
        ),
        format!("{e:?}"),
    )
}

// ---- strict reading ----

fn first_decl_of_kind<'a>(r: &'a mut Value, kind: &str) -> Result<&'a mut Value, Failed> {
    let decls = at(r, "/decls")?
        .as_array_mut()
        .ok_or_else(|| Failed::from("decls is no array"))?;
    decls
        .iter_mut()
        .find(|d| d.pointer("/entity/kind").and_then(Value::as_str) == Some(kind))
        .ok_or_else(|| Failed::from(format!("no {kind} decl")))
}

fn unknown_kind_is_rejected() -> TestResult {
    let mut r = recorded("brief.json")?;
    *at(first_decl_of_kind(&mut r, "record")?, "/entity/kind")? = json!("concept");
    malformed(&r)?;
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/types/0/shape/kind")? = json!("vector");
    malformed(&r)
}

fn unknown_key_is_rejected() -> TestResult {
    let mut r = recorded("brief.json")?;
    at(&mut r, "/decls/0")?
        .as_object_mut()
        .ok_or_else(|| Failed::from("decl is no object"))?
        .insert(String::from("surprise"), json!(1));
    malformed(&r)
}

fn missing_answer_is_not_unresolved() -> TestResult {
    let mut r = recorded("brief.json")?;
    at(&mut r, "/decls/0")?
        .as_object_mut()
        .ok_or_else(|| Failed::from("decl is no object"))?
        .remove("implicit");
    malformed(&r)
}

fn dangling_type_id() -> TestResult {
    let mut r = recorded("brief.json")?;
    let decl = first_decl_of_kind(&mut r, "function")?;
    *at(decl, "/entity/return/type")? = json!(9999);
    invalid_graph(&r, "type id 9999")
}

fn dangling_file_id() -> TestResult {
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/decls/0/loc/file")? = json!(77);
    invalid_graph(&r, "file id 77")
}

fn parent_cycle() -> TestResult {
    let mut r = recorded("brief.json")?;
    // A method's parent is its record; make the record's parent the method.
    let method = first_decl_of_kind(&mut r, "function")?;
    let (Some(m), Some(p)) = (
        method.get("id").and_then(Value::as_u64),
        method.get("parent").and_then(Value::as_u64),
    ) else {
        return Err("the first function has no parent".into());
    };
    *at(&mut r, &format!("/decls/{p}/parent"))? = json!(m);
    invalid_graph(&r, "cycle")
}

/// The record `A` of the brief inheriting `member` from `class`.
fn with_inherited(member: &Value, class: u64, using_in: Option<u64>) -> Result<Value, Failed> {
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/decls/0/entity/inherited")? = json!([{
        "name": "x",
        "member": member,
        "declaring_class": class,
        "access": "public",
        "path": "direct_base",
        "using_in": using_in,
        "state": "visible",
    }]);
    Ok(r)
}

fn inherited_references() -> TestResult {
    // Decl 0 is the full record A with methods and no fields; decl 1 an alias.
    let fine = with_inherited(&json!({"kind": "decl", "decl": 2}), 0, Some(0))?;
    let unit = answer(&fine, 0, &request())??;
    check(
        unit.dump()
            .contains("  inherited x #2 of #0 public direct_base in #0 visible"),
        unit.dump(),
    )?;
    invalid_graph(
        &with_inherited(&json!({"kind": "field", "index": 0}), 0, None)?,
        "position its holder does not have",
    )?;
    invalid_graph(
        &with_inherited(&json!({"kind": "static_field", "index": 0}), 0, None)?,
        "position its holder does not have",
    )?;
    invalid_graph(
        &with_inherited(
            &json!({"kind": "enumerator", "enum": 0, "index": 0}),
            0,
            None,
        )?,
        "position its holder does not have",
    )?;
    invalid_graph(
        &with_inherited(&json!({"kind": "decl", "decl": 2}), 1, None)?,
        "not a full record",
    )?;
    invalid_graph(
        &with_inherited(&json!({"kind": "decl", "decl": 2}), 0, Some(2))?,
        "outside a full record",
    )?;
    invalid_graph(
        &with_inherited(&json!({"kind": "decl", "decl": 999}), 0, None)?,
        "decl id 999",
    )?;
    malformed(&with_inherited(
        &json!({"kind": "base", "decl": 2}),
        0,
        None,
    )?)
}

fn type_built_from_later_row() -> TestResult {
    let mut r = recorded("brief.json")?;
    let types = at(&mut r, "/types")?
        .as_array()
        .ok_or_else(|| Failed::from("types is no array"))?
        .len();
    let pointer = (0..types)
        .find(|i| r.pointer(&format!("/types/{i}/shape/pointee")).is_some())
        .ok_or_else(|| Failed::from("no pointer or reference type"))?;
    *at(&mut r, &format!("/types/{pointer}/shape/pointee"))? = json!(types - 1);
    if pointer == types - 1 {
        return Err("the reference is the last row".into());
    }
    invalid_graph(&r, "does not precede")
}

fn overload_set_disagrees() -> TestResult {
    let mut r = recorded("brief.json")?;
    let sets = at(&mut r, "/overload_sets")?
        .as_array()
        .ok_or_else(|| Failed::from("no sets"))?
        .len();
    let decl = first_decl_of_kind(&mut r, "function")?;
    let set = at(decl, "/entity/overload_set")?;
    let other = (set.as_u64().unwrap_or(0) + 1) % u64::try_from(sets)?;
    *set = json!(other);
    invalid_graph(&r, "overload set")
}

fn status_and_exit_code_disagree() -> TestResult {
    let r = recorded("brief.json")?;
    let e = expect_err(answer(&r, 2, &request())?, "a malformed response")?;
    check(
        matches!(e, Error::MalformedResponse { .. }),
        format!("{e:?}"),
    )
}

// ---- reported errors ----

fn error_response(code: &str, diagnostics: &Value) -> Result<Value, Failed> {
    let mut r = recorded("brief.json")?;
    for key in [
        "selectors",
        "instantiations",
        "constants",
        "macros",
        "decls",
        "types",
        "overload_sets",
        "invalid_decls",
    ] {
        *at(&mut r, &format!("/{key}"))? = json!([]);
    }
    *at(&mut r, "/status")? = json!("error");
    *at(&mut r, "/target")? = Value::Null;
    *at(&mut r, "/errors")? = json!([{"code": code, "message": "m"}]);
    *at(&mut r, "/diagnostics")? = diagnostics.clone();
    Ok(r)
}

fn driver_error() -> TestResult {
    let r = error_response(
        "driver_error",
        &json!([{"level": "error", "message": "unknown argument: '-fnope'", "loc": null, "phase": "driver", "attribution": null}]),
    )?;
    match expect_err(answer(&r, 2, &request())?, "a driver error")? {
        Error::Driver(lines) => check(
            lines == ["error: unknown argument: '-fnope'"],
            format!("{lines:?}"),
        ),
        other => Err(format!("{other:?}").into()),
    }
}

fn fatal_error() -> TestResult {
    let r = error_response(
        "fatal_error",
        &json!([{"level": "fatal", "message": "'x.h' file not found", "loc": {"file": 0, "line": 3, "col": 10}, "phase": "parse", "attribution": null}]),
    )?;
    match expect_err(answer(&r, 2, &request())?, "a fatal error")? {
        Error::Fatal(lines) => check(
            lines.len() == 1
                && lines[0].ends_with("brief.hpp:3:10: fatal error: 'x.h' file not found"),
            format!("{lines:?}"),
        ),
        other => Err(format!("{other:?}").into()),
    }
}

fn refused_request() -> TestResult {
    for (code, refusal) in [
        ("bad_request", Refusal::BadRequest),
        ("protocol_mismatch", Refusal::ProtocolMismatch),
        ("input_not_found", Refusal::InputNotFound),
        ("no_ast", Refusal::NoAst),
        ("unstable_state", Refusal::UnstableState),
    ] {
        let r = error_response(code, &json!([]))?;
        match expect_err(answer(&r, 2, &request())?, "a refusal")? {
            Error::Refused { refusal: got, .. } => check(got == refusal, format!("{got:?}"))?,
            other => return Err(format!("{other:?}").into()),
        }
    }
    Ok(())
}

/// A special member slot names a method of its record, and a count of
/// trailing defaults fits its list.
fn slots_and_defaults_checked() -> TestResult {
    let mut r = recorded("brief.json")?;
    // Decl 1 of the brief is an alias, no method of A.
    *at(
        &mut r,
        "/decls/0/entity/special_members/copy_constructor/decls",
    )? = json!([1]);
    invalid_graph(&r, "not its method")?;
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/types/0/shape")? = json!({
        "kind": "named", "decl": 0, "args": [], "defaults": 1, "aliased": null
    });
    invalid_graph(&r, "1 trailing defaults in a list of 0 arguments")
}

/// A saved response reads as the live one, and keeps what a request's
/// permissions would refuse.
fn saved_response() -> TestResult {
    let live = answer(&recorded("brief.json")?, 0, &request())??;
    let bytes = |v: &Value| serde_json::to_vec(v).map_err(|e| Failed::from(e.to_string()));
    let saved = TranslationUnit::from_response(&bytes(&recorded("brief.json")?)?)?;
    check(saved.dump() == live.dump(), "saved and live graphs differ")?;
    let mut partial = recorded("brief.json")?;
    *at(&mut partial, "/status")? = json!("partial");
    *at(&mut partial, "/errors")? = json!([{"code": "clang_errors", "message": "1 error(s)"}]);
    let unit = TranslationUnit::from_response(&bytes(&partial)?)?;
    check(unit.status() == ParseStatus::Partial, "partial status")?;
    let refused = TranslationUnit::from_response(&bytes(&error_response("no_ast", &json!([]))?)?);
    check(
        matches!(
            refused,
            Err(Error::Refused {
                refusal: Refusal::NoAst,
                ..
            })
        ),
        format!("{refused:?}"),
    )?;
    let mut newer = recorded("brief.json")?;
    *at(&mut newer, "/protocol")? = json!(2);
    let e = TranslationUnit::from_response(&bytes(&newer)?);
    check(
        matches!(e, Err(Error::ProtocolMismatch { found: 2, .. })),
        format!("{e:?}"),
    )?;
    let e = TranslationUnit::from_response(b"not json");
    check(
        matches!(e, Err(Error::MalformedResponse { .. })),
        format!("{e:?}"),
    )
}

fn partial_needs_permission() -> TestResult {
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/status")? = json!("partial");
    *at(&mut r, "/errors")? = json!([{"code": "clang_errors", "message": "1 error(s)"}]);
    let e = expect_err(answer(&r, 0, &request())?, "a partial parse")?;
    check(matches!(e, Error::Partial(_)), format!("{e:?}"))?;
    let unit = answer(&r, 0, &request().allow_partial())??;
    check(unit.status() == ParseStatus::Partial, "partial status")
}

fn unmatched_needs_permission() -> TestResult {
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/selectors/0/status")? = json!("unmatched");
    *at(&mut r, "/selectors/0/decls")? = json!([]);
    *at(&mut r, "/selectors/0/reason")? = json!("no declaration named 'A'");
    match expect_err(answer(&r, 0, &request())?, "unmatched selectors")? {
        Error::UnmatchedSelectors { selectors, .. } => check(
            selectors == ["A: no declaration named 'A'"],
            format!("{selectors:?}"),
        )?,
        other => return Err(format!("{other:?}").into()),
    }
    answer(&r, 0, &request().allow_unmatched())??;
    Ok(())
}

// ---- what travels ----

fn timing_travels_on_stderr() -> TestResult {
    let r = recorded("brief.json")?;
    let fake = Fake::answering(
        &r,
        0,
        Some(r#"autocxx-clang-timing {"parse":300,"extract":20,"serialize":1,"total":330}"#),
    )?;
    let unit = fake.clang()?.extract(&request().timing(true))?;
    let t = unit.timing().ok_or_else(|| Failed::from("no timing"))?;
    check(t.parse == Duration::from_micros(300), format!("{t:?}"))?;
    let plain = fake.clang()?.extract(&request())?;
    check(plain.timing().is_none(), "timing only when requested")?;
    check(plain.dump() == unit.dump(), "timing stays out of the dump")
}

fn requested_timing_missing() -> TestResult {
    let r = recorded("brief.json")?;
    let e = expect_err(answer(&r, 0, &request().timing(true))?, "missing timing")?;
    check(
        matches!(e, Error::MalformedResponse { .. }),
        format!("{e:?}"),
    )
}

fn request_as_sent() -> TestResult {
    let body = serde_json::to_vec(&recorded("brief.json")?)?;
    let fake = Fake::new(
        &[
            "read",
            "record {dir}/sent.json",
            "stdout {dir}/response.json",
            "exit 0",
        ],
        &[("response.json", &body)],
    )?;
    fake.clang()?.extract(
        &Request::header_contents("in/top.h", "struct T {};")
            .file("in/sub.h", "int x;")
            .working_dir("/w")
            .args(["-std=c++20", "-DX=1"])
            .select("A")
            .instantiate("std::vector<int>")
            .constant("X")
            .dependencies(DependencyMode::IncludeEdges),
    )?;
    let got: Value = serde_json::from_slice(&fs::read(fake.path("sent.json"))?)?;
    let want = json!({
        "protocol": 1,
        "working_dir": "/w",
        "input": {"name": "in/top.h", "contents": "struct T {};"},
        "files": [{"name": "in/sub.h", "contents": "int x;"}],
        "args": ["-std=c++20", "-DX=1"],
        "select": ["A"],
        "instantiate": ["std::vector<int>"],
        "constants": ["X"],
        "closure": "selected",
        "dependencies": "include_edges",
        "timing": false
    });
    check(got == want, format!("{got}"))
}

fn dependencies_missing_and_empty() -> TestResult {
    let mut r = recorded("brief.json")?;
    *at(&mut r, "/dependencies")? = Value::Null;
    let unit = answer(&r, 0, &request())??;
    check(unit.dependencies().is_none(), "not requested")?;
    *at(&mut r, "/dependencies")? = json!({"mode": "paths", "files": []});
    let unit = answer(&r, 0, &request())??;
    check(
        unit.dependencies() == Some(&Dependencies::Paths(Vec::new())),
        "requested and empty",
    )
}

fn include_edges() -> TestResult {
    let r = recorded("edges.json")?;
    let unit = answer(&r, 0, &Request::header("deps/top.hpp").select("Top"))??;
    let Some(Dependencies::IncludeEdges(edges)) = unit.dependencies() else {
        return Err("no include edges".into());
    };
    let nested = edges
        .iter()
        .find(|e| {
            unit.file_path(e.file)
                .is_some_and(|p| p.ends_with("deps/nested/inner.hpp"))
        })
        .ok_or_else(|| Failed::from("the nested header is missing"))?;
    let (from, line) = nested
        .included_from
        .ok_or_else(|| Failed::from("no includer"))?;
    check(
        unit.file_path(from)
            .is_some_and(|p| p.ends_with("deps/top.hpp"))
            && line == 11,
        format!("{from:?}:{line}"),
    )
}

fn version_query() -> TestResult {
    let body = serde_json::to_vec(&json!({
        "protocol": 1,
        "tool": {"version": "0.33.0", "llvm_version": "22.1.8", "clang_version": "clang 22", "resource_dir": "/r"}
    }))?;
    let fake = Fake::new(
        &["stdout {dir}/version.json", "exit 0"],
        &[("version.json", &body)],
    )?;
    let info = Executable::locate(Some(&fake.exe))?.version(Duration::from_secs(30))?;
    check(
        info.llvm_version == "22.1.8" && info.protocol == 1,
        format!("{info:?}"),
    )
}

// ---- the graph ----

fn graph_is_typed() -> TestResult {
    let unit = answer(&recorded("brief.json")?, 0, &request())??;
    let a = unit.find("A").ok_or_else(|| Failed::from("no A"))?;
    let record = a
        .as_record()
        .ok_or_else(|| Failed::from("A is no record"))?;
    check(record.layout.is_some_and(|l| l.size == 1), "A has a layout")?;
    let id = unit.find("Id").ok_or_else(|| Failed::from("no Id"))?;
    let alias = id
        .as_alias()
        .ok_or_else(|| Failed::from("Id is no alias"))?;
    let canonical = unit
        .ty(alias.canonical)
        .ok_or_else(|| Failed::from("no canonical row"))?;
    check(
        matches!(canonical.shape, Shape::Builtin { .. }),
        format!("{:?}", canonical.shape),
    )?;
    let f = unit
        .decls()
        .iter()
        .filter_map(|d| d.as_function().map(|f| (d, f)))
        .find(|(d, f)| d.name == "f" && f.deleted.is_no())
        .ok_or_else(|| Failed::from("no f"))?;
    check(f.1.exception.noexcept == Answer::Yes, "f is noexcept")?;
    let name = unit
        .cpp_name(f.0.id)
        .ok_or_else(|| Failed::from("no name"))?;
    check(name.written() == "A::f", name.written())
}

fn dump_brief() -> TestResult {
    let unit = answer(&recorded("brief.json")?, 0, &request())??;
    insta::assert_snapshot!("dump_brief", unit.dump());
    Ok(())
}

fn dump_edges() -> TestResult {
    let unit = answer(
        &recorded("edges.json")?,
        0,
        &Request::header("deps/top.hpp"),
    )??;
    insta::assert_snapshot!("dump_edges", unit.dump());
    Ok(())
}
