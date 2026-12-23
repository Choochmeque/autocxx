// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Builds a fixture as a cargo package of its own and runs it.

use std::fmt::Write as _;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Output, Stdio},
    sync::OnceLock,
};

use toml::{Table, Value};

use crate::{
    encoded_rustflags, keep_last_lines, target_triple, workspace_dirs, FIXTURE_LINK_SEARCH_VAR,
    FIXTURE_PACKAGE_DIR, RS_FIND_KEYS,
};

/// Name of the fixture's package and of its one binary.
const FIXTURE_NAME: &str = "autocxx-fixture";

/// Opens the report of a fixture that built and then failed when run. Tests
/// match on it to tell a runtime failure from a build failure.
pub const RUN_FAILED: &str = "Test case failed at runtime";

/// One fixture build: what to build, and where.
pub struct FixtureBuild<'a> {
    pub(crate) rs_path: &'a Path,
    pub(crate) rustflags: &'a [OsString],
    /// Directory holding the staged library, for the fixture's link search.
    pub(crate) link_search: &'a Path,
    /// This lane's directory; the package and its target directory go in it.
    pub(crate) lane_dir: &'a Path,
    pub(crate) rs_find_env: &'a [(String, OsString)],
}

impl FixtureBuild<'_> {
    /// Builds the fixture and runs it. The `Err` is the report to show: the
    /// compiler's diagnostics, or what the binary printed.
    pub(crate) fn build_and_run(&self) -> Result<(), String> {
        let project = self.lane_dir.join("project");
        std::fs::create_dir_all(&project)
            .map_err(|err| format!("could not create {}: {err}", project.display()))?;
        let manifest = fixture_manifest(base_manifest()?.clone(), self.rs_path)?;
        write(&project.join("Cargo.toml"), &manifest)?;
        // The workspace's resolution, so the fixture builds against the versions
        // the workspace was tested with and `--offline` finds them.
        let lock = workspace_dirs().root.join("Cargo.lock");
        if lock.is_file() {
            std::fs::copy(&lock, project.join("Cargo.lock"))
                .map_err(|err| format!("could not copy {}: {err}", lock.display()))?;
        }

        // The binary's name and path never change, so without this a stale one
        // could stand in for a build cargo judged fresh.
        let clean = self
            .cargo(&project, &["clean", "--package", FIXTURE_NAME])
            .output()
            .map_err(|err| format!("could not run cargo: {err}"))?;
        if !clean.status.success() {
            return Err(cargo_failure("cargo clean failed", &clean));
        }

        let mut build_args = vec!["build", "--bin", FIXTURE_NAME, "--message-format=json"];
        // `-Zsanitizer=thread` is part of the ABI, so rustc will not link it
        // against the prebuilt std: the fixture builds std with it too. The
        // address sanitizer is not, and keeps the prebuilt std.
        if crate::tsan_requested() {
            build_args.push("-Zbuild-std");
        }
        let build = self
            .cargo(&project, &build_args)
            .output()
            .map_err(|err| format!("could not run cargo: {err}"))?;
        let messages = BuildMessages::parse(&String::from_utf8_lossy(&build.stdout));
        if !build.status.success() {
            return Err(summarize(&messages.build_failure(&build.stderr)));
        }
        let exe = messages.executable.as_ref().ok_or_else(|| {
            cargo_failure("cargo build succeeded but named no executable;", &build)
        })?;

        // Run directly, not through `cargo run`: a configured
        // `target.<triple>.runner` is not applied.
        let mut run = Command::new(exe);
        self.apply_env(&mut run);
        let run = run
            .current_dir(&project)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("could not run {}: {err}", exe.display()))?;
        if run.status.success() {
            Ok(())
        } else {
            Err(summarize(&run_failure_report(
                run.status,
                &messages.diagnostics,
                &run.stdout,
                &run.stderr,
            )))
        }
    }

    /// `cargo <args>` run in `project` with this fixture's environment.
    ///
    /// `--target` keeps `rustflags` (the sanitizer among them) off build
    /// scripts and proc macros, and names the triple the C++ was built for.
    fn cargo(&self, project: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        self.apply_env(&mut cmd);
        cmd.args(args)
            .current_dir(project)
            .env("CARGO_TARGET_DIR", self.lane_dir.join("target"))
            .env("CARGO_ENCODED_RUSTFLAGS", encoded_rustflags(self.rustflags))
            .env_remove("RUSTFLAGS")
            .env("CARGO_INCREMENTAL", "0")
            .args(["--offline", "--quiet", "--color=never", "--target"])
            .arg(target_triple())
            .stdin(Stdio::null());
        cmd
    }

    /// The variables both the build and the binary are given. Every
    /// `RS_FIND_KEYS` variable is cleared first so an inherited one cannot
    /// redirect the build.
    fn apply_env(&self, cmd: &mut Command) {
        cmd.env(FIXTURE_LINK_SEARCH_VAR, self.link_search);
        for key in RS_FIND_KEYS {
            cmd.env_remove(key);
        }
        for (key, value) in self.rs_find_env {
            cmd.env(key, value);
        }
    }
}

fn write(path: &Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content)
        .map_err(|err| format!("could not write {}: {err}", path.display()))
}

fn cargo_failure(what: &str, output: &Output) -> String {
    summarize(&format!(
        "{what} ({}):\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn summarize(report: &str) -> String {
    keep_last_lines(&report.lines().collect::<Vec<_>>())
        .unwrap_or_else(|| "the build failed, and cargo printed nothing.".to_string())
}

/// What `cargo build --message-format=json` said.
#[derive(Debug, Default, PartialEq)]
struct BuildMessages {
    /// Every compiler message, rendered as rustc prints it, in order.
    diagnostics: Vec<String>,
    /// stdout lines that were not JSON messages.
    other: Vec<String>,
    executable: Option<PathBuf>,
}

impl BuildMessages {
    fn parse(stdout: &str) -> Self {
        let mut messages = Self::default();
        for line in stdout.lines() {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                messages.other.push(line.to_owned());
                continue;
            };
            match message["reason"].as_str() {
                Some("compiler-message") => {
                    if let Some(rendered) = message["message"]["rendered"].as_str() {
                        messages.diagnostics.push(rendered.trim_end().to_owned());
                    }
                }
                Some("compiler-artifact") if message["target"]["name"] == FIXTURE_NAME => {
                    if let Some(exe) = message["executable"].as_str() {
                        messages.executable = Some(PathBuf::from(exe));
                    }
                }
                _ => {}
            }
        }
        messages
    }

    /// The report for a failed build: the compiler's diagnostics, then
    /// whatever cargo itself said, which covers failures with no diagnostic,
    /// such as a build script's.
    fn build_failure(&self, stderr: &[u8]) -> String {
        let mut report = self.diagnostics.join("\n\n");
        for line in &self.other {
            report.push('\n');
            report.push_str(line);
        }
        report.push('\n');
        report.push_str(&String::from_utf8_lossy(stderr));
        report
    }
}

/// The report for a fixture which built and then failed: how it ended, the
/// build's warnings, and what it printed, last so truncation keeps it.
fn run_failure_report(
    status: ExitStatus,
    diagnostics: &[String],
    stdout: &[u8],
    stderr: &[u8],
) -> String {
    let mut report = format!("{RUN_FAILED} ({status}).\n");
    if !diagnostics.is_empty() {
        report.push_str("\nWARNINGS:\n");
        report.push_str(&diagnostics.join("\n\n"));
        report.push('\n');
    }
    for (name, content) in [("STDOUT", stdout), ("STDERR", stderr)] {
        let content = String::from_utf8_lossy(content);
        let content = content.trim_end();
        if content.is_empty() {
            let _ = writeln!(report, "\n{name}: (empty)");
        } else {
            let _ = writeln!(report, "\n{name}:\n{content}");
        }
    }
    report
}

/// The fixture manifest less its binary, composed once per process.
fn base_manifest() -> Result<&'static Table, String> {
    static BASE: OnceLock<Result<Table, String>> = OnceLock::new();
    BASE.get_or_init(|| {
        let deps_dir = Path::new(FIXTURE_PACKAGE_DIR);
        let read = |path: &Path| {
            std::fs::read_to_string(path)
                .map_err(|err| format!("could not read {}: {err}", path.display()))
        };
        let root = &workspace_dirs().root;
        compose_base_manifest(
            &read(&deps_dir.join("Cargo.toml"))?,
            deps_dir,
            &read(&root.join("Cargo.toml"))?,
            root,
        )
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// The fixture package: `autocxx-fixture-deps`'s dependencies, development
/// ones included, with that package itself added because its build script
/// carries the link search path; the workspace's `[patch]`, `[replace]` and
/// `[workspace.dependencies]`, since a package outside the workspace gets
/// none of them otherwise; and an empty `[workspace]` of its own, because it
/// sits inside the workspace's target directory.
fn compose_base_manifest(
    deps_manifest: &str,
    deps_dir: &Path,
    workspace_manifest: &str,
    workspace_root: &Path,
) -> Result<Table, String> {
    let parse = |text: &str, dir: &Path| {
        text.parse::<Table>()
            .map_err(|err| format!("{}/Cargo.toml is not TOML: {err}", dir.display()))
    };
    let mut deps = parse(deps_manifest, deps_dir)?;
    let mut workspace = parse(workspace_manifest, workspace_root)?;
    if deps.contains_key("features") {
        return Err(format!(
            "{}/Cargo.toml declares [features], which the fixture manifest does not carry",
            deps_dir.display()
        ));
    }
    let package =
        table(&deps, "package").ok_or("the fixture dependency manifest has no [package]")?;
    let name = package
        .get("name")
        .and_then(Value::as_str)
        .ok_or("the fixture dependency package has no name")?
        .to_owned();
    let edition = match package.get("edition") {
        None => Value::String("2015".into()),
        Some(Value::Table(_)) => table(&workspace, "workspace")
            .and_then(|ws| table(ws, "package"))
            .and_then(|p| p.get("edition"))
            .cloned()
            .ok_or(
                "the fixture dependency package inherits an edition the workspace does not set",
            )?,
        Some(edition) => edition.clone(),
    };
    let mut fixture_package = Table::new();
    fixture_package.insert("name".into(), Value::String(FIXTURE_NAME.into()));
    fixture_package.insert("version".into(), Value::String("0.0.0".into()));
    fixture_package.insert("edition".into(), edition);
    if let Some(resolver) = package.get("resolver") {
        fixture_package.insert("resolver".into(), resolver.clone());
    }
    fixture_package.insert("publish".into(), Value::Boolean(false));

    let mut dependencies = merged_dependencies(&mut deps, deps_dir)?;
    let mut itself = Table::new();
    itself.insert("path".into(), Value::String(path_string(deps_dir)?));
    itself.insert("default-features".into(), Value::Boolean(false));
    dependencies.insert(name, Value::Table(itself));

    let mut manifest = Table::new();
    manifest.insert("package".into(), Value::Table(fixture_package));
    manifest.insert("dependencies".into(), Value::Table(dependencies));
    if let Some(Value::Table(mut targets)) = deps.remove("target") {
        for (_, target) in &mut targets {
            if let Value::Table(target) = target {
                let merged = merged_dependencies(target, deps_dir)?;
                target.clear();
                target.insert("dependencies".into(), Value::Table(merged));
            }
        }
        manifest.insert("target".into(), Value::Table(targets));
    }

    let mut fixture_workspace = Table::new();
    if let Some(Value::Table(mut ws)) = workspace.remove("workspace") {
        if let Some(Value::Table(mut ws_deps)) = ws.remove("dependencies") {
            // cargo warns of each workspace dependency no package inherits.
            ws_deps.retain(|name, _| inherits(&manifest, name));
            absolute_paths(&mut ws_deps, workspace_root)?;
            fixture_workspace.insert("dependencies".into(), Value::Table(ws_deps));
        }
    }
    manifest.insert("workspace".into(), Value::Table(fixture_workspace));
    if let Some(Value::Table(mut patch)) = workspace.remove("patch") {
        for (_, registry) in &mut patch {
            if let Value::Table(registry) = registry {
                absolute_paths(registry, workspace_root)?;
            }
        }
        manifest.insert("patch".into(), Value::Table(patch));
    }
    if let Some(Value::Table(mut replace)) = workspace.remove("replace") {
        absolute_paths(&mut replace, workspace_root)?;
        manifest.insert("replace".into(), Value::Table(replace));
    }
    Ok(manifest)
}

/// `base` with the fixture's one binary, `main`, as manifest text.
fn fixture_manifest(mut base: Table, main: &Path) -> Result<String, String> {
    let mut bin = Table::new();
    bin.insert("name".into(), Value::String(FIXTURE_NAME.into()));
    bin.insert("path".into(), Value::String(path_string(main)?));
    base.insert("bin".into(), Value::Array(vec![Value::Table(bin)]));
    Ok(base.to_string())
}

/// Whether a dependency of `manifest`, under any target, is the workspace's
/// `name`.
fn inherits(manifest: &Table, name: &str) -> bool {
    let from_workspace = |deps: &Table| {
        table(deps, name)
            .and_then(|dep| dep.get("workspace"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let targets = table(manifest, "target")
        .into_iter()
        .flat_map(|targets| targets.values().filter_map(Value::as_table));
    std::iter::once(manifest)
        .chain(targets)
        .filter_map(|t| table(t, "dependencies"))
        .any(from_workspace)
}

fn table<'a>(t: &'a Table, key: &str) -> Option<&'a Table> {
    t.get(key).and_then(Value::as_table)
}

/// `t`'s `[dependencies]` and `[dev-dependencies]` as one table, with every
/// relative `path` made absolute against `dir`.
fn merged_dependencies(t: &mut Table, dir: &Path) -> Result<Table, String> {
    let mut merged = Table::new();
    for key in ["dependencies", "dev-dependencies", "dev_dependencies"] {
        if let Some(Value::Table(deps)) = t.remove(key) {
            merged.extend(deps);
        }
    }
    absolute_paths(&mut merged, dir)?;
    Ok(merged)
}

/// Makes each entry's `path` absolute against `dir`, which is what a relative
/// one meant where it was written.
fn absolute_paths(entries: &mut Table, dir: &Path) -> Result<(), String> {
    for (_, entry) in entries.iter_mut() {
        let Some(path) = entry.as_table_mut().and_then(|e| e.get_mut("path")) else {
            continue;
        };
        if let Some(relative) = path.as_str() {
            let absolute = path_string(&dir.join(relative))?;
            *path = Value::String(absolute);
        }
    }
    Ok(())
}

fn path_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{} cannot be written into a manifest", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        absolute_paths, compose_base_manifest, fixture_manifest, merged_dependencies,
        run_failure_report, table, BuildMessages, Table, Value, FIXTURE_NAME, RUN_FAILED,
    };
    use crate::FIXTURE_PACKAGE_DIR;
    use std::path::{Path, PathBuf};

    const DEPS: &str = r#"
        [package]
        name = "fixture-deps"
        version = "0.1.0"
        edition = "2021"

        [dependencies]
        autocxx = { path = "../..", version = "=0.31.0" }
        cxx = "1.0.161"
        shared = { workspace = true }

        [dev-dependencies]
        once_cell = "1.7"

        [target.'cfg(windows)'.dependencies]
        local = { path = "local" }
        on_windows = { workspace = true }
    "#;

    const WORKSPACE: &str = r#"
        [workspace]
        members = ["a"]

        [workspace.dependencies]
        shared = { path = "shared" }
        on_windows = "2"
        unused = "1"

        [patch.crates-io]
        cxx = { path = "../cxx" }
    "#;

    fn dirs() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join("ws");
        (root.join("it").join("deps"), root)
    }

    fn compose(deps: &str) -> Result<Table, String> {
        let (deps_dir, root) = dirs();
        compose_base_manifest(deps, &deps_dir, WORKSPACE, &root)
    }

    /// `dir`'s manifest with every dependency's `path` resolved to the
    /// directory it names, so that two manifests' entries can be compared.
    fn manifest_in(dir: &Path) -> Table {
        let manifest = dir.join("Cargo.toml");
        std::fs::read_to_string(&manifest)
            .expect("the manifest is readable")
            .parse::<Table>()
            .expect("the manifest is TOML")
    }

    fn canonical_paths(entries: &mut Table) {
        for (_, entry) in entries.iter_mut() {
            if let Some(path) = entry.as_table_mut().and_then(|e| e.get_mut("path")) {
                let resolved = std::fs::canonicalize(path.as_str().expect("a path is a string"))
                    .expect("a dependency's path exists");
                *path = Value::String(resolved.display().to_string());
            }
        }
    }

    /// Fixtures build offline, so what they build against is in cargo's cache
    /// only if building the harness fetched it.
    #[test]
    fn the_harness_depends_on_everything_a_fixture_builds_against() {
        let fixture_dir = Path::new(FIXTURE_PACKAGE_DIR);
        let mut fixture = manifest_in(fixture_dir);
        let mut wanted =
            merged_dependencies(&mut fixture, fixture_dir).expect("the paths are printable");
        if let Some(Value::Table(targets)) = fixture.remove("target") {
            for (_, target) in targets {
                if let Value::Table(mut target) = target {
                    wanted.extend(
                        merged_dependencies(&mut target, fixture_dir)
                            .expect("the paths are printable"),
                    );
                }
            }
        }
        canonical_paths(&mut wanted);

        let harness_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut declared = table(&manifest_in(harness_dir), "dependencies")
            .cloned()
            .expect("the harness has [dependencies]");
        absolute_paths(&mut declared, harness_dir).expect("the paths are printable");
        canonical_paths(&mut declared);

        let differing: Vec<_> = wanted
            .iter()
            .filter(|&(name, entry)| declared.get(name) != Some(entry))
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(
            differing.is_empty(),
            "integration-tests/Cargo.toml must declare these as \
             integration-tests/fixture-deps/Cargo.toml does: {differing:?}"
        );
    }

    fn get<'a>(t: &'a Table, path: &[&str]) -> &'a toml::Value {
        let (last, init) = path.split_last().unwrap();
        let mut t = t;
        for key in init {
            t = t[*key].as_table().unwrap_or_else(|| panic!("{key} in {t}"));
        }
        &t[*last]
    }

    #[test]
    fn relative_paths_are_made_absolute_where_they_were_written() {
        let (deps_dir, root) = dirs();
        let m = compose(DEPS).unwrap();
        let path = |p: &[&str]| PathBuf::from(get(&m, p).as_str().unwrap());
        assert_eq!(
            path(&["dependencies", "autocxx", "path"]),
            deps_dir.join("../..")
        );
        assert_eq!(
            path(&["target", "cfg(windows)", "dependencies", "local", "path"]),
            deps_dir.join("local")
        );
        assert_eq!(
            path(&["patch", "crates-io", "cxx", "path"]),
            root.join("../cxx")
        );
        assert_eq!(
            path(&["workspace", "dependencies", "shared", "path"]),
            root.join("shared")
        );
    }

    #[test]
    fn only_inherited_workspace_dependencies_are_carried() {
        let m = compose(DEPS).unwrap();
        let carried: Vec<_> = get(&m, &["workspace", "dependencies"])
            .as_table()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(carried, ["on_windows", "shared"]);
    }

    #[test]
    fn dependencies_are_carried_and_the_package_itself_added() {
        let (deps_dir, _) = dirs();
        let m = compose(DEPS).unwrap();
        assert_eq!(get(&m, &["dependencies", "cxx"]).as_str(), Some("1.0.161"));
        assert_eq!(
            get(&m, &["dependencies", "autocxx", "version"]).as_str(),
            Some("=0.31.0")
        );
        assert_eq!(
            get(&m, &["dependencies", "once_cell"]).as_str(),
            Some("1.7")
        );
        let itself = get(&m, &["dependencies", "fixture-deps"])
            .as_table()
            .unwrap();
        assert_eq!(
            itself["path"].as_str().map(Path::new),
            Some(deps_dir.as_path())
        );
        assert_eq!(itself["default-features"].as_bool(), Some(false));
    }

    #[test]
    fn the_package_is_its_own_workspace() {
        let m = compose(DEPS).unwrap();
        assert!(m["workspace"].as_table().unwrap().get("members").is_none());
        assert_eq!(get(&m, &["package", "name"]).as_str(), Some(FIXTURE_NAME));
        assert_eq!(get(&m, &["package", "edition"]).as_str(), Some("2021"));
        assert_eq!(get(&m, &["package", "publish"]).as_bool(), Some(false));
    }

    #[test]
    fn an_inherited_edition_is_the_workspaces() {
        let (deps_dir, root) = dirs();
        let deps = DEPS.replace("edition = \"2021\"", "edition.workspace = true");
        let ws = format!("{WORKSPACE}\n[workspace.package]\nedition = \"2018\"\n");
        let m = compose_base_manifest(&deps, &deps_dir, &ws, &root).unwrap();
        assert_eq!(get(&m, &["package", "edition"]).as_str(), Some("2018"));
    }

    #[test]
    fn features_are_refused_rather_than_dropped() {
        let err = compose(&format!("{DEPS}\n[features]\nx = []\n")).unwrap_err();
        assert!(err.contains("[features]"), "{err}");
    }

    #[test]
    fn the_manifest_names_the_fixture_as_its_binary() {
        let main = std::env::temp_dir().join("a dir").join("input.rs");
        let text = fixture_manifest(compose(DEPS).unwrap(), &main).unwrap();
        let m: Table = text.parse().unwrap();
        let bins = m["bin"].as_array().unwrap();
        assert_eq!(bins.len(), 1);
        assert_eq!(bins[0]["name"].as_str(), Some(FIXTURE_NAME));
        assert_eq!(
            bins[0]["path"].as_str().map(Path::new),
            Some(main.as_path())
        );
    }

    #[test]
    fn build_messages_keep_diagnostics_in_order_and_find_the_binary() {
        let stdout = [
            r#"{"reason":"compiler-artifact","target":{"name":"cxx"},"executable":null}"#,
            r#"{"reason":"compiler-message","message":{"rendered":"warning: one\n","level":"warning"}}"#,
            r#"{"reason":"compiler-message","message":{"rendered":"error[E0425]: two\n","level":"error"}}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"autocxx-fixture"},"executable":"/t/autocxx-fixture"}"#,
            "not json",
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");
        let messages = BuildMessages::parse(&stdout);
        assert_eq!(messages.diagnostics, ["warning: one", "error[E0425]: two"]);
        assert_eq!(messages.other, ["not json"]);
        assert_eq!(
            messages.executable,
            Some(PathBuf::from("/t/autocxx-fixture"))
        );
        let report = messages.build_failure(b"error: could not compile\n");
        assert!(
            report.ends_with("error: could not compile\n"),
            "cargo's own words come last: {report}"
        );
        assert!(report.contains("error[E0425]: two"), "{report}");
    }

    #[test]
    fn a_runtime_failure_says_so_and_keeps_what_the_binary_printed_last() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--no-such-flag-for-this-test")
            .output()
            .unwrap()
            .status;
        assert!(!status.success());
        let report = run_failure_report(status, &["warning: w".into()], b"out\n", b"err\n");
        assert!(report.starts_with(RUN_FAILED), "{report}");
        assert!(report.contains("WARNINGS:\nwarning: w"), "{report}");
        assert!(report.trim_end().ends_with("STDERR:\nerr"), "{report}");
        let quiet = run_failure_report(status, &[], b"", b"");
        assert!(quiet.contains("STDOUT: (empty)"), "{quiet}");
        assert!(!quiet.contains("WARNINGS"), "{quiet}");
    }
}
