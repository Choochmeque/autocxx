// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The client against a real extractor, named by `AUTOCXX_CLANG_PATH`.
//! Without one every test is reported ignored, with the reason, and a line
//! says so: none of them passes without running.

use std::path::{Path, PathBuf};
use std::time::Duration;

use autocxx_clang::model::{
    Answer, Completion, Decl, DeclId, Dependencies, ExceptionState, InstantiationStatus, MemberRef,
    ParseStatus, Reason, Record, Requirement, SelectorStatus, Shape, SpecialMember, TypeId,
};
use autocxx_clang::{Clang, DependencyMode, Error, Executable, Refusal, Request, TranslationUnit};
use libtest_mimic::{Arguments, Failed, Trial};

type TestResult = Result<(), Failed>;
type Test = fn(&Clang) -> TestResult;

/// A target whose layout every host can parse for, for tests that compare
/// sizes or text. Only headers without system includes use it.
const FIXED_TARGET: &str = "--target=x86_64-unknown-linux-gnu";

fn main() {
    let tests: Vec<(&str, Test)> = vec![
        ("version_and_protocol", version_and_protocol),
        ("box1_table_after_child_exit", box1_table_after_child_exit),
        ("box1_implicit_members", box1_implicit_members),
        (
            "box2_graph_integrity_and_boundaries",
            box2_graph_integrity_and_boundaries,
        ),
        (
            "box3_in_memory_header_with_relative_include",
            box3_in_memory_header_with_relative_include,
        ),
        ("box3_bad_inputs", box3_bad_inputs),
        ("sema_alive_requests", sema_alive_requests),
        ("determinism", determinism),
        (
            "completeness_behind_a_pointer",
            completeness_behind_a_pointer,
        ),
        (
            "completeness_by_value_in_both_orders",
            completeness_by_value_in_both_orders,
        ),
        (
            "failed_completion_stays_local",
            failed_completion_stays_local,
        ),
        ("sema_work_before_facts", sema_work_before_facts),
        ("recovery", recovery),
        ("dependency_modes", dependency_modes),
        ("every_inclusion_is_an_edge", every_inclusion_is_an_edge),
        ("file_ids_from_hashed_tables", file_ids_from_hashed_tables),
        ("request_numbers_and_keys", request_numbers_and_keys),
        ("inherited_members", inherited_members),
        ("template_defaults", template_defaults),
        ("special_member_slots", special_member_slots),
        ("dump_snapshots", dump_snapshots),
    ];
    let clang = Executable::locate(None).map(Clang::new);
    if let Err(e) = &clang {
        println!("acceptance tests not run: {e}");
    }
    let trials = tests
        .into_iter()
        .map(|(name, test)| {
            let clang = clang.as_ref().ok().cloned();
            let ignored = clang.is_none();
            Trial::test(name, move || {
                clang
                    .as_ref()
                    .map_or_else(|| Err("no extractor".into()), test)
            })
            .with_ignored_flag(ignored)
        })
        .collect();
    libtest_mimic::run(&Arguments::from_args(), trials).exit();
}

// ---- helpers ----

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

/// Arguments that let the host's Clang find its standard library. On macOS
/// a Clang outside Xcode needs the SDK named.
fn host_args() -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    std::process::Command::new("xcrun")
        .arg("--show-sdk-path")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|sdk| vec![String::from("-isysroot"), sdk.trim().to_owned()])
        .unwrap_or_default()
}

/// A fixture header parsed from the fixtures directory.
fn fixture(name: &str) -> Request {
    Request::header(name).working_dir(fixtures())
}

fn check(cond: bool, what: impl std::fmt::Display) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(what.to_string().into())
    }
}

fn expect_err<T: std::fmt::Debug>(r: Result<T, Error>, what: &str) -> Result<Error, Failed> {
    match r {
        Ok(v) => Err(format!("expected {what}, got {v:?}").into()),
        Err(e) => Ok(e),
    }
}

fn find<'a>(unit: &'a TranslationUnit, name: &str) -> Result<&'a Decl, Failed> {
    unit.find(name)
        .ok_or_else(|| Failed::from(format!("no {name} in\n{}", unit.dump())))
}

fn record<'a>(unit: &'a TranslationUnit, name: &str) -> Result<&'a Record, Failed> {
    find(unit, name)?
        .as_record()
        .ok_or_else(|| Failed::from(format!("{name} is no record")))
}

/// The record a display name names, such as a specialization.
fn record_shown<'a>(
    unit: &'a TranslationUnit,
    shown: &str,
) -> Result<(&'a Decl, &'a Record), Failed> {
    unit.decls()
        .iter()
        .find_map(|d| (d.display_name == shown).then_some(d).zip(d.as_record()))
        .ok_or_else(|| Failed::from(format!("no record shown as {shown}")))
}

fn methods<'a>(
    unit: &'a TranslationUnit,
    r: &Record,
) -> Vec<(&'a Decl, &'a autocxx_clang::model::Function)> {
    r.methods
        .iter()
        .filter_map(|m| unit.decl(*m))
        .filter_map(|d| d.as_function().map(|f| (d, f)))
        .collect()
}

/// The declaration a type row names, through any number of pointers.
fn pointee_decl(
    unit: &TranslationUnit,
    ty: autocxx_clang::model::TypeId,
) -> Option<autocxx_clang::model::DeclId> {
    let mut t = unit.ty(ty)?;
    for _ in 0..unit.types().len() {
        match &t.shape {
            Shape::Pointer(p) | Shape::LvalueReference(p) | Shape::RvalueReference(p) => {
                t = unit.ty(*p)?;
            }
            Shape::Named(n) => return Some(n.decl),
            _ => return None,
        }
    }
    None
}

// ---- tests ----

fn version_and_protocol(clang: &Clang) -> TestResult {
    let info = clang.executable().version(Duration::from_secs(30))?;
    check(
        info.protocol == autocxx_clang::PROTOCOL,
        format!("{info:?}"),
    )?;
    check(
        info.llvm_version.starts_with("21.") || info.llvm_version.starts_with("22."),
        &info.llvm_version,
    )
}

/// The brief's table, read after the extractor has exited.
fn box1_table_after_child_exit(clang: &Clang) -> TestResult {
    let unit = clang.extract(&fixture("brief.hpp").select("A").select("Id"))?;
    let a = record(&unit, "A")?;
    let f: Vec<_> = methods(&unit, a)
        .into_iter()
        .filter(|(d, _)| d.name == "f")
        .collect();
    check(f.len() == 2, "two overloads of f")?;
    check(
        f[0].1.overload_set == f[1].1.overload_set,
        "one overload set",
    )?;
    check(f[0].0.id != f[1].0.id, "two ids")?;
    let (lvalue, rvalue) = (f[0].1, f[1].1);
    let lm = lvalue
        .method
        .as_ref()
        .ok_or_else(|| Failed::from("no receiver"))?;
    check(lm.is_const == Answer::Yes, "const receiver")?;
    check(
        lm.ref_qualifier == autocxx_clang::model::RefQualifier::Lvalue,
        "lvalue receiver",
    )?;
    check(
        lvalue.params[0].has_default == Answer::Yes,
        "default argument",
    )?;
    check(lvalue.exception.noexcept == Answer::Yes, "noexcept")?;
    check(rvalue.deleted == Answer::Yes, "deleted rvalue overload")?;
    // The alias is its own declaration, apart from `unsigned int`.
    let id = find(&unit, "Id")?;
    let alias = id
        .as_alias()
        .ok_or_else(|| Failed::from("Id is no alias"))?;
    let ret = unit
        .ty(lvalue.ret.ty)
        .ok_or_else(|| Failed::from("no return type"))?;
    check(
        matches!(&ret.shape, Shape::Named(n) if n.decl == id.id),
        format!("{:?}", ret.shape),
    )?;
    let canonical = unit
        .ty(alias.canonical)
        .ok_or_else(|| Failed::from("no canonical"))?;
    check(
        matches!(
            canonical.shape,
            Shape::Builtin {
                builtin: autocxx_clang::model::Builtin::UnsignedInt,
                ..
            }
        ),
        format!("{:?}", canonical.shape),
    )
}

fn box1_implicit_members(clang: &Clang) -> TestResult {
    let unit = clang.extract(&fixture("brief.hpp").select("A"))?;
    let a = record(&unit, "A")?;
    check(a.implicit_members_declared, "implicit members declared")?;
    let mut special: Vec<SpecialMember> = methods(&unit, a)
        .iter()
        .filter(|(d, _)| d.implicit == Answer::Yes)
        .filter_map(|(_, f)| f.method.as_ref().and_then(|m| m.special))
        .collect();
    special.sort_by_key(|s| format!("{s:?}"));
    check(special.len() == 6, format!("{special:?}"))?;
    for (d, f) in methods(&unit, a) {
        if d.implicit == Answer::Yes {
            check(
                f.exception.state == ExceptionState::Evaluated
                    && f.exception.noexcept == Answer::Yes,
                format!("{} {:?}", d.display_name, f.exception),
            )?;
        }
    }
    Ok(())
}

fn box2_graph_integrity_and_boundaries(clang: &Clang) -> TestResult {
    let unit = clang.extract(&fixture("graph.hpp").select("Node"))?;
    let node_decl = find(&unit, "Node")?;
    let node = record(&unit, "Node")?;
    let next = &node.fields[0];
    check(
        pointee_decl(&unit, next.ty.ty) == Some(node_decl.id),
        "Node* names Node's own id",
    )?;
    let fwd = record(&unit, "Fwd")?;
    check(
        fwd.complete == Answer::No && fwd.layout.is_none(),
        "Fwd is incomplete",
    )?;
    check(
        fwd.required == Requirement::Declaration,
        "a pointer needs only a declaration",
    )?;
    let later = record(&unit, "Later")?;
    check(
        later.complete == Answer::Yes && later.redecls == 2,
        "Later is complete",
    )?;
    let pair = record(&unit, "Pair")?;
    check(
        pair.required == Requirement::Layout,
        "a field by value needs a layout",
    )?;
    let (a, b) = (&pair.fields[0].ty, &pair.fields[1].ty);
    check(a.spelling == "U1" && b.spelling == "U2", "spellings kept")?;
    check(a.ty != b.ty, "two alias rows")?;
    check(
        unit.canonical(a.ty).map(|t| t.id) == unit.canonical(b.ty).map(|t| t.id),
        "one canonical type",
    )?;
    check(unit.find("Unrelated").is_none(), "Unrelated is absent")?;
    check(
        unit.find("unrelated_fn").is_none(),
        "unrelated_fn is absent",
    )?;
    for d in unit.decls() {
        check(
            !d.inclusion.is_empty(),
            format!("{} has a reason", d.display_name),
        )?;
    }
    check(
        find(&unit, "Pair")?.included_for(Reason::ByValue),
        "Pair is there because Node stores it",
    )
}

fn box3_in_memory_header_with_relative_include(clang: &Clang) -> TestResult {
    let top = "#pragma once\n#include \"sub/dep.hpp\"\n#include \"real/on_disk.hpp\"\nstruct Top { Dep d; OnDisk o; };\n";
    let dep = "#pragma once\nstruct Dep {\n  int x;\n};\n";
    let unit = clang.extract(
        &Request::header_contents("inc/top.hpp", top)
            .file("inc/sub/dep.hpp", dep)
            .working_dir(fixtures())
            .select("Top")
            .dependencies(DependencyMode::IncludeEdges),
    )?;
    let Some(Dependencies::IncludeEdges(edges)) = unit.dependencies() else {
        return Err("no include edges".into());
    };
    let edge = |suffix: &str| {
        edges
            .iter()
            .find(|e| unit.file_path(e.file).is_some_and(|p| p.ends_with(suffix)))
            .ok_or_else(|| Failed::from(format!("{suffix} is not listed")))
    };
    let dep_edge = edge("inc/sub/dep.hpp")?;
    let disk_edge = edge("inc/real/on_disk.hpp")?;
    let includer = |e: &autocxx_clang::model::IncludeEdge| {
        e.included_from
            .and_then(|(f, line)| Some((unit.file_path(f)?, line)))
    };
    check(
        includer(dep_edge).is_some_and(|(p, l)| p.ends_with("inc/top.hpp") && l == 2),
        "dep.hpp is included from top.hpp line 2",
    )?;
    check(
        includer(disk_edge).is_some_and(|(p, l)| p.ends_with("inc/top.hpp") && l == 3),
        "on_disk.hpp is included from top.hpp line 3",
    )?;
    let origin = |e: &autocxx_clang::model::IncludeEdge| unit.file(e.file).map(|f| f.origin);
    check(
        origin(dep_edge) == Some(autocxx_clang::model::Origin::InMemory)
            && origin(disk_edge) == Some(autocxx_clang::model::Origin::Disk),
        "origins",
    )?;
    let dep_decl = find(&unit, "Dep")?;
    let loc = dep_decl
        .location
        .ok_or_else(|| Failed::from("no location"))?;
    check(loc.line == 2 && loc.col == 8, format!("{loc:?}"))
}

fn box3_bad_inputs(clang: &Clang) -> TestResult {
    let e = expect_err(
        clang.extract(&fixture("brief.hpp").select("Nope")),
        "unmatched",
    )?;
    check(
        matches!(e, Error::UnmatchedSelectors { .. }),
        format!("{e:?}"),
    )?;
    let e = expect_err(
        clang.extract(&fixture("brief.hpp").protocol_for_testing(99)),
        "a protocol refusal",
    )?;
    check(
        matches!(
            e,
            Error::Refused {
                refusal: Refusal::ProtocolMismatch,
                ..
            }
        ),
        format!("{e:?}"),
    )?;
    let e = expect_err(
        clang.extract(&fixture("no-such-header.hpp")),
        "a missing header",
    )?;
    check(
        matches!(
            e,
            Error::Refused {
                refusal: Refusal::InputNotFound,
                ..
            }
        ),
        format!("{e:?}"),
    )?;
    let e = expect_err(
        clang.extract(&Request::header_contents(
            "m.hpp",
            "#include \"absent.hpp\"\n",
        )),
        "a fatal error",
    )?;
    check(
        matches!(&e, Error::Fatal(lines) if lines.iter().any(|l| l.contains("absent.hpp"))),
        format!("{e:?}"),
    )?;
    let e = expect_err(
        clang.extract(&fixture("brief.hpp").arg("-fno-such-flag-at-all")),
        "a driver error",
    )?;
    check(matches!(e, Error::Driver(_)), format!("{e:?}"))
}

fn sema_alive_requests(clang: &Clang) -> TestResult {
    let unit = clang.extract(
        &fixture("sema.hpp")
            .args(host_args())
            .select("HoldsRef")
            .select("Uses")
            .instantiate("std::vector<int>"),
    )?;
    // A reference member deletes the default constructor and the
    // assignments.
    let holds = record(&unit, "HoldsRef")?;
    for (d, f) in methods(&unit, holds) {
        let special = f.method.as_ref().and_then(|m| m.special);
        let deleted = f.deleted == Answer::Yes;
        match special {
            Some(
                SpecialMember::DefaultConstructor
                | SpecialMember::CopyAssignment
                | SpecialMember::MoveAssignment,
            ) => {
                check(deleted, format!("{} is deleted", d.display_name))?;
            }
            Some(SpecialMember::CopyConstructor | SpecialMember::Destructor) => {
                check(
                    !deleted && f.method.as_ref().is_some_and(|m| m.trivial == Answer::Yes),
                    format!("{} is trivial", d.display_name),
                )?;
            }
            _ => {}
        }
    }
    // A conditional noexcept resolves through the template argument.
    let ctor = |shown: &str| -> Result<Answer, Failed> {
        let (_, r) = record_shown(&unit, shown)?;
        methods(&unit, r)
            .iter()
            .find(|(d, f)| {
                d.implicit == Answer::No
                    && f.role == autocxx_clang::model::FunctionRole::Constructor
            })
            .map(|(_, f)| f.exception.noexcept)
            .ok_or_else(|| Failed::from(format!("no constructor of {shown}")))
    };
    check(ctor("Wrap<int>")? == Answer::Yes, "Wrap<int>() is noexcept")?;
    check(
        ctor("Wrap<Thrower>")? == Answer::No,
        "Wrap<Thrower>() may throw",
    )?;
    let vector = unit
        .instantiation("std::vector<int>")
        .ok_or_else(|| Failed::from("no instantiation result"))?;
    check(
        vector.status == InstantiationStatus::Complete,
        format!("{vector:?}"),
    )?;
    let decl = vector
        .decl
        .and_then(|d| unit.decl(d))
        .ok_or_else(|| Failed::from("no decl"))?;
    let r = decl.as_record().ok_or_else(|| Failed::from("no record"))?;
    let unresolved: Vec<&str> = methods(&unit, r)
        .iter()
        .filter(|(_, f)| f.exception.state == ExceptionState::Unevaluated)
        .map(|(d, _)| d.display_name.as_str())
        .collect();
    check(r.methods.len() > 20, format!("{} methods", r.methods.len()))?;
    check(unresolved.is_empty(), format!("unresolved: {unresolved:?}"))
}

fn determinism(clang: &Clang) -> TestResult {
    let forward = fixture("graph.hpp")
        .select("Node")
        .select("Pair")
        .select("Later");
    let reversed = fixture("graph.hpp")
        .select("Later")
        .select("::Pair")
        .select("Node");
    let a = clang.response_bytes(&forward)?;
    let b = clang.response_bytes(&forward)?;
    check(a == b, "two runs give the same bytes")?;
    let c = clang.response_bytes(&reversed)?;
    // Spellings are reported as requested; everything else matches.
    let unit_a = clang.extract(&forward)?;
    let unit_c = clang.extract(&reversed)?;
    check(
        unit_a.decls() == unit_c.decls() && unit_a.types() == unit_c.types(),
        "reordered request, same graph",
    )?;
    check(
        a.len() + 2 == c.len(),
        format!(
            "only the two-character spelling differs: {} and {}",
            a.len(),
            c.len()
        ),
    )?;
    let reordered = fixture("graph.hpp")
        .select("Later")
        .select("Pair")
        .select("Node");
    check(
        clang.response_bytes(&reordered)? == a,
        "reordered request, same bytes",
    )
}

fn completeness_behind_a_pointer(clang: &Clang) -> TestResult {
    let unit = clang.extract(
        &fixture("completeness_ptr.hpp")
            .args(host_args())
            .select("ByPointer"),
    )?;
    let (_, vector) = record_shown(&unit, "std::vector<Arr<float, 4>>")?;
    check(
        vector.required == Requirement::Declaration,
        format!("{:?}", vector.required),
    )?;
    check(
        vector.completion == Completion::NotNeeded && vector.layout.is_none(),
        format!("{:?} {:?}", vector.completion, vector.layout),
    )
}

fn completeness_by_value_in_both_orders(clang: &Clang) -> TestResult {
    let forward = fixture("completeness_both.hpp")
        .args(host_args())
        .select("ByPointer")
        .select("ByValue");
    let reversed = fixture("completeness_both.hpp")
        .args(host_args())
        .select("ByValue")
        .select("ByPointer");
    let unit = clang.extract(&forward)?;
    let (vector_decl, vector) = record_shown(&unit, "std::vector<Arr<float, 4>>")?;
    check(
        vector.required == Requirement::Layout,
        format!("{:?}", vector.required),
    )?;
    check(vector.layout.is_some(), "the inline field has a layout")?;
    // One canonical identity: the pointer's pointee and the field's type.
    let by_pointer = record(&unit, "ByPointer")?;
    let by_value = record(&unit, "ByValue")?;
    let pointee = pointee_decl(&unit, by_pointer.fields[0].ty.ty);
    let field = pointee_decl(&unit, by_value.fields[0].ty.ty);
    check(
        pointee == Some(vector_decl.id) && field == Some(vector_decl.id),
        "one declaration for both uses",
    )?;
    // The vector stores its elements behind pointers: the element type is
    // not completed, and no unrelated member is instantiated for it.
    let arr = record_shown(&unit, "Arr<float, 4>")?.1;
    check(
        arr.required == Requirement::Declaration && arr.completion == Completion::NotNeeded,
        format!("{:?} {:?}", arr.required, arr.completion),
    )?;
    check(
        clang.response_bytes(&forward)? == clang.response_bytes(&reversed)?,
        "either order, same bytes",
    )
}

fn failed_completion_stays_local(clang: &Clang) -> TestResult {
    let unit = clang.extract(
        &fixture("completion_failure.hpp")
            .arg(FIXED_TARGET)
            .select("make")
            .select("Fine"),
    )?;
    check(unit.status() == ParseStatus::Ok, "the parse stays clean")?;
    let (rejects_decl, rejects) = record_shown(&unit, "Rejects<int>")?;
    check(
        rejects.completion == Completion::Failed,
        format!("{:?}", rejects.completion),
    )?;
    check(
        unit.invalid_decls().contains(&rejects_decl.id),
        "the failed record is invalid",
    )?;
    check(unit.invalid_decls().len() == 1, "nothing else is")?;
    let attributed = unit.diagnostics().iter().filter(|d| d.is_error()).all(|d| {
        d.attribution
            == Some(autocxx_clang::model::Attribution::Decl(Some(
                rejects_decl.id,
            )))
    });
    check(attributed, "the error belongs to the completion")?;
    check(
        record(&unit, "Fine")?.layout.is_some_and(|l| l.size == 4),
        "Fine is intact",
    )?;
    check(
        unit.selectors()
            .iter()
            .all(|s| s.status == SelectorStatus::Matched),
        "both selectors match",
    )
}

/// Resolving an exception specification completes a type the walk had
/// already passed; the facts must still come from the final state.
fn sema_work_before_facts(clang: &Clang) -> TestResult {
    let unit = clang.extract(
        &fixture("spec_completes.hpp")
            .arg(FIXED_TARGET)
            .select("A<int>"),
    )?;
    let (_, a) = record_shown(&unit, "A<int>")?;
    let f = methods(&unit, a)
        .into_iter()
        .find(|(d, _)| d.name == "f")
        .ok_or_else(|| Failed::from("no f"))?;
    check(
        f.1.exception.noexcept == Answer::Yes,
        format!("{:?}", f.1.exception),
    )?;
    let (_, x) = record_shown(&unit, "X<int>")?;
    check(
        x.complete == Answer::Yes && x.layout.is_some_and(|l| l.size == 4) && x.fields.len() == 1,
        format!("{x:?}"),
    )?;
    check(
        unit.sema_work().passes > 1,
        "the Sema work took its own pass",
    )
}

fn recovery(clang: &Clang) -> TestResult {
    let request = fixture("recovery.hpp")
        .arg(FIXED_TARGET)
        .select("Broken")
        .select("Clean");
    let e = expect_err(clang.extract(&request), "a partial parse")?;
    check(matches!(e, Error::Partial(_)), format!("{e:?}"))?;
    let unit = clang.extract(&request.allow_partial())?;
    check(unit.status() == ParseStatus::Partial, "partial")?;
    let broken = find(&unit, "Broken")?;
    let r = broken
        .as_record()
        .ok_or_else(|| Failed::from("no record"))?;
    check(r.fields[0].ty.invalid, "the unknown field type is flagged")?;
    check(
        unit.invalid_decls().contains(&broken.id),
        "Broken is listed invalid",
    )?;
    let clean = find(&unit, "Clean")?;
    check(
        !unit.invalid_decls().contains(&clean.id),
        "Clean is trusted",
    )?;
    check(
        clean
            .as_record()
            .is_some_and(|c| c.layout.is_some_and(|l| l.size == 4)),
        "Clean keeps its layout",
    )
}

fn dependency_modes(clang: &Clang) -> TestResult {
    let base = fixture("deps/top.hpp").select("Top");
    let none = clang.extract(&base.clone().dependencies(DependencyMode::None))?;
    let paths = clang.extract(&base.clone().dependencies(DependencyMode::Paths))?;
    let edges = clang.extract(&base.dependencies(DependencyMode::IncludeEdges))?;
    check(
        none.dependencies().is_none(),
        "none requested, none reported",
    )?;
    let listed = |unit: &TranslationUnit| -> Vec<String> {
        unit.dependencies()
            .map(Dependencies::files)
            .unwrap_or_default()
            .iter()
            .filter_map(|f| unit.file_path(*f))
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect()
    };
    for unit in [&paths, &edges] {
        let files = listed(unit);
        check(
            files.iter().any(|p| p.ends_with("deps/nested/inner.hpp")),
            format!("{files:?}"),
        )?;
        check(
            !files.iter().any(|p| p.contains("__autocxx_request__")),
            "the request file is not a dependency",
        )?;
    }
    check(
        listed(&paths) == listed(&edges),
        "both modes list the same files",
    )?;
    // The facts do not depend on the mode.
    let facts = |unit: &TranslationUnit| -> String {
        unit.dump()
            .lines()
            .filter(|l| {
                !l.starts_with("file ") && !l.starts_with("dependencies") && !l.starts_with("  f")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    check(
        facts(&none) == facts(&paths) && facts(&paths) == facts(&edges),
        "same facts in every mode",
    )
}

/// A header without a guard, included twice, enters twice.
fn every_inclusion_is_an_edge(clang: &Clang) -> TestResult {
    let request = |mode| {
        Request::header_contents(
            "twice/top.hpp",
            "#include \"once.hpp\"\n#include \"once.hpp\"\n",
        )
        .file("twice/once.hpp", "extern int counter;\n")
        .working_dir(fixtures())
        .dependencies(mode)
    };
    let edges = clang.extract(&request(DependencyMode::IncludeEdges))?;
    let paths = clang.extract(&request(DependencyMode::Paths))?;
    let Some(Dependencies::IncludeEdges(list)) = edges.dependencies() else {
        return Err("no include edges".into());
    };
    let top = list
        .iter()
        .find(|e| e.included_from.is_none())
        .ok_or_else(|| Failed::from("no edge for the request's header"))?
        .file;
    let lines: Vec<u32> = list
        .iter()
        .filter(|e| {
            edges
                .file_path(e.file)
                .is_some_and(|p| p.ends_with("twice/once.hpp"))
        })
        .filter_map(|e| e.included_from)
        .filter(|(from, _)| *from == top)
        .map(|(_, line)| line)
        .collect();
    check(lines == [1, 2], format!("{list:?}"))?;
    let once = |unit: &TranslationUnit| -> usize {
        unit.dependencies()
            .map(Dependencies::files)
            .unwrap_or_default()
            .iter()
            .filter(|f| {
                unit.file_path(**f)
                    .is_some_and(|p| p.ends_with("twice/once.hpp"))
            })
            .count()
    };
    check(
        once(&edges) == 1 && once(&paths) == 1,
        "files() lists each file once",
    )
}

/// File ids are given in an order that does not come from a hash table:
/// two headers that each define one macro, nothing selected, no dependency
/// list, so only the macro locations give the files ids.
fn file_ids_from_hashed_tables(clang: &Clang) -> TestResult {
    let request = Request::header_contents(
        "hashed/top.hpp",
        "#include \"first.hpp\"\n#include \"second.hpp\"\n",
    )
    .file("hashed/first.hpp", "#define FIRST_MACRO 1\n")
    .file("hashed/second.hpp", "#define SECOND_MACRO 2\n")
    .working_dir(fixtures())
    .dependencies(DependencyMode::None);
    let first = clang.response_bytes(&request)?;
    for run in 1..30 {
        check(
            clang.response_bytes(&request)? == first,
            format!("run {run} differs from the first"),
        )?;
    }
    Ok(())
}

/// Sends request text the builder cannot write.
fn raw_request(clang: &Clang, body: &str) -> Result<String, Failed> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut child = Command::new(clang.executable().path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Failed::from(e.to_string()))?;
    let mut stdin = child.stdin.take().ok_or_else(|| Failed::from("no stdin"))?;
    stdin
        .write_all(body.as_bytes())
        .map_err(|e| Failed::from(e.to_string()))?;
    drop(stdin);
    let out = child
        .wait_with_output()
        .map_err(|e| Failed::from(e.to_string()))?;
    String::from_utf8(out.stdout).map_err(|e| Failed::from(e.to_string()))
}

/// The protocol number is compared at its full width, and an error names
/// the same unknown key on every run.
fn request_numbers_and_keys(clang: &Clang) -> TestResult {
    let e = expect_err(
        clang.extract(&fixture("brief.hpp").protocol_for_testing(4_294_967_297)),
        "a protocol refusal",
    )?;
    check(
        matches!(
            e,
            Error::Refused {
                refusal: Refusal::ProtocolMismatch,
                ..
            }
        ),
        format!("{e:?}"),
    )?;
    let input = r#""input":{"path":"brief.hpp"}"#;
    for (protocol, wanted) in [
        ("18446744073709551617", "must be an integer"),
        ("9223372036854775808", "must be an integer"),
        ("\"1\"", "must be an integer"),
        ("1.5", "must be an integer"),
    ] {
        let out = raw_request(clang, &format!(r#"{{"protocol":{protocol},{input}}}"#))?;
        check(
            out.contains("bad_request") && out.contains(wanted),
            format!("{protocol}: {out}"),
        )?;
    }
    let body = format!(r#"{{"protocol":1,"zz_late":1,"aa_early":1,"mm_middle":1,{input}}}"#);
    for _ in 0..20 {
        let out = raw_request(clang, &body)?;
        check(out.contains("unknown request key 'aa_early'"), &out)?;
    }
    Ok(())
}

/// Each inherited member of `class` as
/// `member of owner access path [in class] state`, a function with its
/// parameter spellings.
fn inherited_lines(unit: &TranslationUnit, class: &str) -> Result<Vec<String>, Failed> {
    let shown = |id: DeclId| {
        unit.decl(id)
            .map_or_else(|| format!("#{}", id.index()), |d| d.display_name.clone())
    };
    let mut out = Vec::new();
    for i in &record(unit, class)?.inherited {
        let owner = unit
            .decl(i.declaring_class)
            .and_then(Decl::as_record)
            .ok_or_else(|| Failed::from(format!("{} has no owner", i.name)))?;
        let member = match i.member {
            MemberRef::Field(n) => owner.fields.get(n).map(|f| f.name.clone()),
            MemberRef::StaticField(n) => owner.static_fields.get(n).map(|f| f.name.clone()),
            MemberRef::Enumerator { decl, index } => unit
                .decl(decl)
                .and_then(Decl::as_enum)
                .and_then(|e| e.enumerators.get(index))
                .map(|e| e.name.clone()),
            MemberRef::Decl(d) => unit.decl(d).map(|d| {
                d.as_function().map_or_else(
                    || d.name.clone(),
                    |f| {
                        let params: Vec<&str> =
                            f.params.iter().map(|p| p.ty.spelling.as_str()).collect();
                        format!("{}({})", d.name, params.join(", "))
                    },
                )
            }),
        }
        .ok_or_else(|| Failed::from(format!("{} does not resolve", i.name)))?;
        let via = i
            .using_in
            .map(|u| format!(" in {}", shown(u)))
            .unwrap_or_default();
        out.push(
            format!(
                "{member} of {} {:?} {:?}{via} {:?}",
                shown(i.declaring_class),
                i.access,
                i.path,
                i.state
            )
            .to_lowercase(),
        );
    }
    Ok(out)
}

fn has(lines: &[String], wanted: &[&str]) -> TestResult {
    for w in wanted {
        check(
            lines.iter().any(|l| l == w),
            format!("no '{w}' in\n{}", lines.join("\n")),
        )?;
    }
    Ok(())
}

fn inherited_members(clang: &Clang) -> TestResult {
    let classes = [
        "PubD",
        "ProtD",
        "PrivD",
        "Grand",
        "Widen",
        "Narrow",
        "FromNested",
        "Both",
        "Hider",
        "Diamond",
        "Inheriting",
        "FromTemplate",
    ];
    let request = classes
        .iter()
        .fold(fixture("inherit.hpp").arg(FIXED_TARGET), |r, c| {
            r.select(format!("inh::{c}"))
        });
    let unit = clang.extract(&request)?;
    inherited_access(&unit)?;
    inherited_lookup(&unit)?;
    let small = clang.extract(
        &fixture("inherit.hpp")
            .arg(FIXED_TARGET)
            .select("inh::Widen")
            .select("inh::Both")
            .select("inh::Inheriting"),
    )?;
    insta::assert_snapshot!("inherit", small.dump());
    Ok(())
}

/// Access through public, protected and private bases and through
/// using-declarations.
fn inherited_access(unit: &TranslationUnit) -> TestResult {
    let lines = |c: &str| inherited_lines(unit, &format!("inh::{c}"));
    // Plain inheritance: the base's access caps the member's.
    has(
        &lines("PubD")?,
        &[
            "pub_field of inh::plain public directbase visible",
            "prot_field of inh::plain protected directbase visible",
            "priv_field of inh::plain none directbase visible",
            "pub_fn() of inh::plain public directbase visible",
            "pub_static of inh::plain public directbase visible",
            "colour of inh::plain public directbase visible",
            "red of inh::plain public directbase visible",
            "alias of inh::plain public directbase visible",
        ],
    )?;
    has(
        &lines("ProtD")?,
        &[
            "pub_field of inh::plain protected directbase visible",
            "prot_field of inh::plain protected directbase visible",
            "priv_field of inh::plain none directbase visible",
        ],
    )?;
    has(
        &lines("PrivD")?,
        &[
            "pub_field of inh::plain private directbase visible",
            "prot_field of inh::plain private directbase visible",
        ],
    )?;
    has(
        &lines("Grand")?,
        &["pub_field of inh::plain public indirectbase visible"],
    )?;
    // A using-declaration changes the access and hides the base's own entry.
    has(
        &lines("Widen")?,
        &[
            "prot_fn() of inh::plain public usingdeclaration in inh::widen visible",
            "prot_field of inh::plain public usingdeclaration in inh::widen visible",
            "prot_fn() of inh::plain protected directbase hidden",
            "prot_field of inh::plain protected directbase hidden",
        ],
    )?;
    has(
        &lines("Narrow")?,
        &["pub_fn() of inh::plain private usingdeclaration in inh::narrow visible"],
    )?;
    Ok(())
}

/// Nested qualifiers, two paths, hiding, virtual bases, inheriting
/// constructors and a template base.
fn inherited_lookup(unit: &TranslationUnit) -> TestResult {
    let lines = |c: &str| inherited_lines(unit, &format!("inh::{c}"));
    // A member of a nested class named through its full qualifier.
    has(
        &lines("FromNested")?,
        &[
            "f() of inh::outer::in public usingdeclaration in inh::fromnested visible",
            "f(int) of inh::outer::in public usingdeclaration in inh::fromnested visible",
            "f() of inh::outer::in public directbase hidden",
        ],
    )?;
    // Static members through two paths are one entity; a field is not.
    has(
        &lines("Both")?,
        &[
            "count of inh::shared public indirectbase visible",
            "bump() of inh::shared public indirectbase visible",
            "value of inh::shared public indirectbase ambiguous",
        ],
    )?;
    has(
        &lines("Hider")?,
        &["pub_fn() of inh::plain public directbase hidden"],
    )?;
    // One virtual base subobject: no ambiguity.
    has(
        &lines("Diamond")?,
        &[
            "v of inh::vbase public indirectbase visible",
            "vf() of inh::vbase public indirectbase visible",
        ],
    )?;
    // Inheriting constructors keep their own access; a derived constructor
    // with the same parameters hides one; copy and move are not inherited.
    has(
        &lines("Inheriting")?,
        &[
            "ctors(int) of inh::ctors public usingdeclaration in inh::inheriting visible",
            "ctors(double) of inh::ctors public usingdeclaration in inh::inheriting hidden",
            "ctors(char) of inh::ctors protected usingdeclaration in inh::inheriting visible",
            "ctors(const ctors &) of inh::ctors public usingdeclaration in inh::inheriting hidden",
            "ctors(ctors &&) of inh::ctors public usingdeclaration in inh::inheriting hidden",
        ],
    )?;
    // A class template specialization as the base.
    has(
        &lines("FromTemplate")?,
        &[
            "item of inh::tbase<int> public directbase visible",
            "get() of inh::tbase<int> public directbase visible",
        ],
    )?;
    Ok(())
}

/// Trailing arguments equal to their parameter's default, as written and
/// in the canonical type.
fn template_defaults(clang: &Clang) -> TestResult {
    let unit = clang.extract(&fixture("slots.hpp").arg(FIXED_TARGET).select("slots::Uses"))?;
    let uses = record(&unit, "slots::Uses")?;
    let named = |ty: TypeId| match unit.ty(ty).map(|t| &t.shape) {
        Some(Shape::Named(n)) => Some((n.args.as_ref().map_or(0, Vec::len), n.defaults)),
        Some(Shape::Pointer(p)) => match unit.ty(*p).map(|t| &t.shape) {
            Some(Shape::Named(n)) => Some((n.args.as_ref().map_or(0, Vec::len), n.defaults)),
            _ => None,
        },
        _ => None,
    };
    let mut seen = Vec::new();
    for f in &uses.fields {
        let canonical = unit
            .canonical(f.ty.ty)
            .map(|t| t.id)
            .ok_or_else(|| Failed::from("no canonical type"))?;
        seen.push((f.name.as_str(), named(f.ty.ty), named(canonical)));
    }
    check(
        seen == [
            ("written_short", Some((1, 0)), Some((2, 1))),
            ("written_long", Some((2, 1)), Some((2, 1))),
            ("other_allocator", Some((2, 0)), Some((2, 0))),
            ("packed", Some((2, 0)), Some((2, 0))),
        ],
        format!("{seen:?}"),
    )?;
    let (_, vec) = record_shown(&unit, "slots::Vec<int>")?;
    check(
        vec.template.as_ref().is_some_and(|s| s.defaults == 1),
        format!("{:?}", vec.template),
    )
}

/// Each special member slot as Clang declares it.
fn special_member_slots(clang: &Clang) -> TestResult {
    let unit = clang.extract(
        &fixture("slots.hpp")
            .arg(FIXED_TARGET)
            .select("slots::NoCopy")
            .select("slots::MoveOnly")
            .select("slots::Plain"),
    )?;
    let slots = |name: &str| -> Result<Vec<String>, Failed> {
        let r = record(&unit, name)?;
        let s = r
            .special_members
            .as_ref()
            .ok_or_else(|| Failed::from(format!("{name} has no slots")))?;
        Ok([
            &s.default_constructor,
            &s.copy_constructor,
            &s.move_constructor,
            &s.copy_assignment,
            &s.move_assignment,
            &s.destructor,
        ]
        .iter()
        .map(|x| {
            let deleted = if x.deleted == Answer::Yes {
                " deleted"
            } else {
                ""
            };
            format!("{:?}{deleted} {}", x.declared, x.decls.len()).to_lowercase()
        })
        .collect())
    };
    let wanted = |v: [&str; 6]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let got = slots("slots::NoCopy")?;
    check(
        got == wanted([
            "user 1",
            "user deleted 1",
            "notdeclared 0",
            "implicit 1",
            "notdeclared 0",
            "implicit 1",
        ]),
        format!("{got:?}"),
    )?;
    let got = slots("slots::MoveOnly")?;
    check(
        got == wanted([
            "notdeclared 0",
            "implicit deleted 1",
            "user 1",
            "implicit deleted 1",
            "user 1",
            "implicit 1",
        ]),
        format!("{got:?}"),
    )?;
    let got = slots("slots::Plain")?;
    check(
        got == wanted([
            "implicit 1",
            "implicit 1",
            "implicit 1",
            "implicit 1",
            "implicit 1",
            "implicit 1",
        ]),
        format!("{got:?}"),
    )
}

fn dump_snapshots(clang: &Clang) -> TestResult {
    let brief = clang.extract(
        &fixture("brief.hpp")
            .arg(FIXED_TARGET)
            .select("A")
            .select("Id"),
    )?;
    insta::assert_snapshot!("brief", brief.dump());
    let graph = clang.extract(&fixture("graph.hpp").arg(FIXED_TARGET).select("Node"))?;
    insta::assert_snapshot!("graph", graph.dump());
    Ok(())
}
