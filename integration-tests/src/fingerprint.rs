// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Skips a fixture build which a passing run already made from the same inputs.
//!
//! Off unless [`STORE_VAR`] is set, and refused when `CI` is set: it is for
//! local runs, and CI builds every fixture.
//!
//! A fixture's result is decided by what goes into its C++ and Rust builds.
//! Once the bindings are generated, all of that is on disk or in the harness's
//! hands, so it is hashed - the fixture's fingerprint - and looked up among
//! the fingerprints of fixtures which built and ran successfully. A match
//! returns success without building; anything else builds as usual, and a
//! fixture which then passes has its fingerprint recorded. Generation and the
//! checks of the generated code run either way.
//!
//! A fingerprint is SHA-256 over, each field labelled and length-prefixed:
//!
//! * the global component (below);
//! * whether `AUTOCXX_FORCE_WRAPPER_GENERATION` is set;
//! * every file in the fixture's directory, by relative path and content: the
//!   header, the Rust (which holds the directives) and the C++ as the test
//!   wrote them, `cxx.h`, and everything autocxx generated;
//! * the C++ compiler command as cc describes it - the compiler's path, every
//!   argument and the variables cc sets for it - with the fixture directory's
//!   path replaced by a placeholder, the sources it compiles named the same
//!   way, the content of any source outside the fixture's directory, and what
//!   the compiler says its version is;
//! * the rustc flags the fixture is built with, and how it finds its bindings.
//!
//! The global component is what can change a result without changing any of
//! that:
//!
//! * the content of every package the fixture's Rust builds from source: those
//!   with no registry source in the dependency graph of
//!   `integration-tests/fixture-deps`, so the `autocxx` runtime crate, its macro
//!   and parser crates, and `fixture-deps` itself. A package's directory is
//!   read except for hidden entries, nested packages, cargo build directories
//!   and the literal entries of its manifest's `exclude`;
//! * this harness: `integration-tests` read the same way, less its `tests`
//!   directory, whose part in a fixture's build is the inputs above;
//! * `Cargo.lock`, which pins every other dependency;
//! * every cargo configuration file which applies to the workspace or to the
//!   fixtures' build directories, and the one in cargo's home;
//! * `rustc -vV`, `cargo -V` and the target triple;
//! * the environment variables which reach a compiler, linker, sanitizer or
//!   cargo, `PATH` among them - see [`relevant_env_name`]. In `PATH` and the
//!   library search paths cargo extends, an entry in the target directory is
//!   named relative to it - see [`env_value_parts`].
//!
//! The engine and bindgen are not in it: what they do to a fixture is in the
//! files they generate.
//!
//! Where the checkout and the target directory are is not in it either, so a
//! store recorded in one checkout serves another of the same sources. Every
//! entry under the target directory in `PATH` and the library search paths is
//! named relative to it, whoever put it there. Any other absolute path stays
//! as it is: a cargo configuration file inside the checkout is hashed by its
//! path, and so is the value of any other variable.
//!
//! What a fingerprint does not see, so what can make a skipped fixture one
//! which would now fail:
//!
//! * files outside the fixture's directory reached by `#include` or
//!   `include!`;
//! * system headers, the SDK and system libraries changing under an unchanged
//!   compiler version;
//! * hidden files, nested packages and `package.exclude`d paths of the hashed
//!   packages;
//! * environment variables outside the list, such as one a fixture reads when
//!   it runs;
//! * a source edited while the suite runs: the global component is read once
//!   per process;
//! * two suite processes sharing one target directory at once, which shares
//!   the fixtures' build directories, was never supported and can now record
//!   one fixture's pass under another's fingerprint;
//! * a fixture whose result depends on its own absolute path, or on where the
//!   checkout or the target directory is;
//! * the contents of the directories on `PATH` and the library search paths,
//!   the target directory's own `debug` and `debug/deps` included;
//! * a target directory spelled differently in a search path than cargo
//!   reports it, through a symbolic link or in another case: the comparison
//!   is lexical, so such an entry is hashed whole and only costs the reuse.
//!
//! The store is trusted: any file in `passed/` named by a digest counts as a
//! pass, so point [`STORE_VAR`] only at a directory used for nothing else.
//!
//! The store is a directory: `passed/` holds one file per fingerprint which
//! passed, named by its hex digest and written by an atomic rename, and `runs/`
//! one report per test process, a line per fixture saying `skipped`, `passed`
//! (built, and recorded) or `failed` (built, not recorded). A test can have
//! several fixtures; one which fails generation or a check of the generated
//! code never reaches the report. Fixtures which are built are also named on
//! stderr as they finish. Deleting the directory forgets everything.
//!
//! Record on a clean checkout of `main`, then check a branch:
//!
//! ```text
//! git switch main
//! AUTOCXX_TEST_FINGERPRINTS=default cargo test --workspace --test integration_tests
//! AUTOCXX_TEST_FINGERPRINTS=default AUTOCXX_FORCE_WRAPPER_GENERATION=1 cargo test --workspace --test integration_tests
//! git switch my-branch
//! AUTOCXX_TEST_FINGERPRINTS=default cargo test --workspace --test integration_tests
//! AUTOCXX_TEST_FINGERPRINTS=default AUTOCXX_FORCE_WRAPPER_GENERATION=1 cargo test --workspace --test integration_tests
//! ```
//!
//! `default` is `test-fingerprints` in the cargo target directory; any other
//! value has to be an absolute path.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex, PoisonError,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use once_cell::sync::OnceCell;
use sha2::{Digest, Sha256};
use toml::{Table, Value};

use crate::{lanes_root, target_triple, workspace_dirs, FIXTURE_PACKAGE_DIR};

/// Names the store, and turns the mode on.
pub const STORE_VAR: &str = "AUTOCXX_TEST_FINGERPRINTS";

/// The value of [`STORE_VAR`] which picks the store under the target directory.
const DEFAULT_STORE: &str = "default";

/// Changing what a fingerprint covers changes this, so no earlier one matches.
const FORMAT: &str = "autocxx test fingerprint 2";

/// Stands in for the fixture's directory, which is a new one every run.
const TEST_DIR_PLACEHOLDER: &[u8] = b"<fixture dir>";

/// The variables holding a list of directories to which cargo adds
/// directories in the target directory: the library search path of each
/// platform, and `PATH`, which is Windows'.
const LIBRARY_PATH_VARS: [&str; 5] = [
    "PATH",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "LIBPATH",
];

type Digest32 = [u8; 32];

/// A file's name, as the platform encodes it, and its content.
type NamedContent = (Vec<u8>, Vec<u8>);

/// SHA-256 over labelled, length-prefixed fields, so no two different
/// sequences of fields hash the same bytes.
struct Framed(Sha256);

impl Framed {
    fn new() -> Self {
        let mut framed = Self(Sha256::new());
        framed.field("format", FORMAT.as_bytes());
        framed
    }

    fn field(&mut self, label: &str, bytes: &[u8]) {
        self.0.update(label.len().to_le_bytes());
        self.0.update(label.as_bytes());
        self.0.update(bytes.len().to_le_bytes());
        self.0.update(bytes);
    }

    fn finish(self) -> Digest32 {
        self.0.finalize().into()
    }
}

fn hex(digest: &Digest32) -> String {
    digest.iter().fold(String::new(), |mut s, byte| {
        // Writing to a `String` cannot fail.
        let _ = write!(s, "{byte:02x}");
        s
    })
}

/// Where the store is, from [`STORE_VAR`]'s value and whether `CI` is set.
/// `None` is the mode being off.
fn store_dir(
    value: Option<OsString>,
    ci: bool,
    default: impl FnOnce() -> PathBuf,
) -> Result<Option<PathBuf>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if ci {
        return Err(format!(
            "{STORE_VAR} is set, and so is CI. Skipping fixture builds by fingerprint \
             is for local runs only: CI builds every fixture. Unset {STORE_VAR}."
        ));
    }
    if value == DEFAULT_STORE {
        return Ok(Some(default()));
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(Some(path))
    } else {
        Err(format!(
            "{STORE_VAR} has to be `{DEFAULT_STORE}` or an absolute path, not {:?}",
            path.display()
        ))
    }
}

/// The store this process uses, opened on first use; `None` when the mode is
/// off.
fn store() -> Result<Option<&'static Store>, String> {
    static STORE: OnceCell<Result<Option<Store>, String>> = OnceCell::new();
    STORE
        .get_or_init(|| {
            let dir = store_dir(
                std::env::var_os(STORE_VAR),
                std::env::var_os("CI").is_some(),
                || workspace_dirs().target_dir.join("test-fingerprints"),
            )?;
            dir.map(|dir| Store::open(&dir, global_component()?))
                .transpose()
        })
        .as_ref()
        .map(Option::as_ref)
        .map_err(Clone::clone)
}

/// The fingerprints of fixtures which passed, and this process's report.
struct Store {
    passed: PathBuf,
    global: Digest32,
    report: Mutex<File>,
    /// Version output per compiler path, asked once.
    compilers: Mutex<HashMap<PathBuf, Vec<u8>>>,
}

impl Store {
    fn open(dir: &Path, global: Digest32) -> Result<Self, String> {
        static OPENED: AtomicUsize = AtomicUsize::new(0);
        let passed = dir.join("passed");
        let runs = dir.join("runs");
        for dir in [&passed, &runs] {
            fs::create_dir_all(dir)
                .map_err(|err| format!("could not create {}: {err}", dir.display()))?;
        }
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        // Numbered as well, for a process which opens more than one store.
        let report_path = runs.join(format!(
            "{started}-{}-{}.txt",
            std::process::id(),
            OPENED.fetch_add(1, Ordering::Relaxed)
        ));
        let report = File::options()
            .create_new(true)
            .append(true)
            .open(&report_path)
            .map_err(|err| format!("could not create {}: {err}", report_path.display()))?;
        to_stderr(&format!(
            "{STORE_VAR}: fixture builds are skipped where {} has a passing fingerprint; \
             this process's report is {}\n",
            passed.display(),
            report_path.display()
        ));
        Ok(Self {
            passed,
            global,
            report: Mutex::new(report),
            compilers: Mutex::new(HashMap::new()),
        })
    }

    fn has_passed(&self, digest: &Digest32) -> bool {
        self.passed.join(hex(digest)).is_file()
    }

    /// Records `digest` as passed. A temporary file renamed into place, so a
    /// reader sees the entry whole or not at all, and writers of the same
    /// entry, which write the same thing, cannot tear it.
    fn record_passed(&self, digest: &Digest32, test: &str) -> Result<(), String> {
        static TEMPORARIES: AtomicUsize = AtomicUsize::new(0);
        let name = hex(digest);
        let entry = self.passed.join(&name);
        let temporary = self.passed.join(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            TEMPORARIES.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&temporary, format!("{test}\n"))
            .and_then(|()| fs::rename(&temporary, &entry))
            .map_err(|err| format!("could not record {}: {err}", entry.display()))
    }

    fn report(&self, outcome: &str, test: &str, digest: &Digest32) -> Result<(), String> {
        let line = format!("{outcome}\t{test}\t{}\n", hex(digest));
        self.report
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(line.as_bytes())
            .map_err(|err| format!("could not write this run's fingerprint report: {err}"))
    }

    fn compiler_identity(&self, compiler: &Path) -> Result<Vec<u8>, String> {
        let known = self
            .compilers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(compiler)
            .cloned();
        if let Some(identity) = known {
            return Ok(identity);
        }
        // cl.exe has no `--version`: run bare, it prints its banner and usage.
        let is_cl = compiler
            .file_stem()
            .is_some_and(|stem| stem.eq_ignore_ascii_case("cl"));
        let args: &[&str] = if is_cl { &[] } else { &["--version"] };
        let identity = tool_output(compiler.as_os_str(), args, None)?;
        self.compilers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(compiler.to_owned(), identity.clone());
        Ok(identity)
    }
}

/// Writes to the process's stderr directly, which the test harness's output
/// capture does not intercept. Best effort: a report line which cannot be
/// written is not worth failing a test for, and the run's report file keeps it.
fn to_stderr(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// What a fixture's build is made from, as the harness holds it once the
/// generated code has been checked.
pub struct FixtureInputs<'a> {
    pub test_dir: &'a Path,
    pub cc: &'a cc::Build,
    pub rustflags: &'a [OsString],
    pub wrappers_forced: bool,
}

/// What to do with a fixture.
pub enum Lookup {
    /// The mode is off: build.
    Off,
    /// A fixture with this fingerprint passed: skip the build.
    Passed,
    /// Build, and then [`Pending::finish`].
    Unknown(Pending),
}

/// A fixture being built whose fingerprint is to be recorded if it passes.
pub struct Pending {
    store: &'static Store,
    digest: Digest32,
    test: String,
}

impl Pending {
    /// Records the fingerprint if the build `passed`, and reports the outcome.
    ///
    /// # Errors
    ///
    /// Returns the reason when the store or the report cannot be written.
    pub fn finish(self, passed: bool) -> Result<(), String> {
        finish(self.store, &self.digest, &self.test, passed)
    }
}

fn finish(store: &Store, digest: &Digest32, test: &str, passed: bool) -> Result<(), String> {
    let outcome = if passed { "passed" } else { "failed" };
    to_stderr(&format!("{STORE_VAR}: built {test}: {outcome}\n"));
    if passed {
        store.record_passed(digest, test)?;
    }
    store.report(outcome, test, digest)
}

/// Looks the fixture up.
///
/// # Errors
///
/// Returns the reason when the mode is refused or misconfigured, or a file the
/// fingerprint covers cannot be read.
pub fn lookup(inputs: &FixtureInputs<'_>) -> Result<Lookup, String> {
    let Some(store) = store()? else {
        return Ok(Lookup::Off);
    };
    let test = std::thread::current()
        .name()
        .unwrap_or("(unnamed thread)")
        .to_owned();
    let snapshot = Snapshot::take(inputs, store)?;
    let digest = snapshot.digest(&store.global);
    if store.has_passed(&digest) {
        store.report("skipped", &test, &digest)?;
        Ok(Lookup::Passed)
    } else {
        Ok(Lookup::Unknown(Pending {
            store,
            digest,
            test,
        }))
    }
}

/// Everything per fixture that goes into its fingerprint.
struct Snapshot {
    wrappers_forced: bool,
    /// Relative path, `/`-separated, and content, in path order.
    files: Vec<NamedContent>,
    /// The compiler's path, then its arguments.
    compiler_command: Vec<Vec<u8>>,
    compiler_env: Vec<(Vec<u8>, Vec<u8>)>,
    compiler_identity: Vec<u8>,
    sources: Vec<Vec<u8>>,
    /// Path and content of each source outside the fixture's directory.
    external_sources: Vec<NamedContent>,
    rustflags: Vec<Vec<u8>>,
}

impl Snapshot {
    fn take(inputs: &FixtureInputs<'_>, store: &Store) -> Result<Self, String> {
        let normalised = |s: &OsStr| {
            replace_bytes(
                s.as_encoded_bytes(),
                inputs.test_dir.as_os_str().as_encoded_bytes(),
                TEST_DIR_PLACEHOLDER,
            )
        };
        let tool = inputs.cc.try_get_compiler().map_err(|err| {
            format!("cc could not describe the compiler, so the fixture has no fingerprint: {err}")
        })?;
        let compiler_command = std::iter::once(tool.path().as_os_str())
            .chain(tool.args().iter().map(OsString::as_os_str))
            .map(normalised)
            .collect();
        let compiler_env = tool
            .get_envs()
            .map(|(key, value)| (normalised(key), normalised(value)))
            .collect();
        let mut files = Vec::new();
        read_tree(inputs.test_dir, inputs.test_dir, &[], &mut files)?;
        Ok(Self {
            wrappers_forced: inputs.wrappers_forced,
            files,
            compiler_command,
            compiler_env,
            compiler_identity: store.compiler_identity(tool.path())?,
            sources: inputs
                .cc
                .get_files()
                .map(|file| normalised(file.as_os_str()))
                .collect(),
            external_sources: external_sources(inputs.test_dir, inputs.cc.get_files())?,
            rustflags: inputs
                .rustflags
                .iter()
                .map(|flag| flag.as_encoded_bytes().to_vec())
                .collect(),
        })
    }

    fn digest(&self, global: &Digest32) -> Digest32 {
        let mut framed = Framed::new();
        framed.field("global", global);
        framed.field("wrappers forced", &[u8::from(self.wrappers_forced)]);
        for (path, content) in &self.files {
            framed.field("file", path);
            framed.field("content", content);
        }
        for arg in &self.compiler_command {
            framed.field("compiler command", arg);
        }
        for (key, value) in &self.compiler_env {
            framed.field("compiler env", key);
            framed.field("compiler env value", value);
        }
        framed.field("compiler identity", &self.compiler_identity);
        for source in &self.sources {
            framed.field("source", source);
        }
        for (path, content) in &self.external_sources {
            framed.field("external source", path);
            framed.field("external source content", content);
        }
        for flag in &self.rustflags {
            framed.field("rustflag", flag);
        }
        // Constant in `do_run_test_manual`, and the fixture build depends on
        // them: hashed so a change to either is a change to the format.
        framed.field("rs find", b"AUTOCXX_RS");
        framed.field("staged headers", b"input.h cxx.h");
        framed.finish()
    }
}

/// `haystack` with every occurrence of a non-empty `needle` replaced.
fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut rest = haystack;
    while let Some((before, after)) = rest
        .windows(needle.len())
        .position(|w| w == needle)
        .and_then(|at| rest.split_at_checked(at))
    {
        out.extend_from_slice(before);
        match after.strip_prefix(needle) {
            Some(next) => {
                out.extend_from_slice(replacement);
                rest = next;
            }
            None => rest = after,
        }
    }
    out.extend_from_slice(rest);
    out
}

/// Path and content of each of `sources` outside `test_dir`, whose content
/// the fixture's files do not already cover.
fn external_sources<'a>(
    test_dir: &Path,
    sources: impl Iterator<Item = &'a Path>,
) -> Result<Vec<NamedContent>, String> {
    sources
        .filter(|source| !source.starts_with(test_dir))
        .map(|source| {
            fs::read(source)
                .map(|content| (source.as_os_str().as_encoded_bytes().to_vec(), content))
                .map_err(|err| {
                    format!(
                        "could not read {} for a fingerprint: {err}",
                        source.display()
                    )
                })
        })
        .collect()
}

/// Appends every file under `dir` to `out` as (path relative to `root`,
/// content), in path order. Skips hidden entries, the literal relative paths
/// in `excluded`, and below `root` any directory holding a package of its own
/// or a cargo build directory.
fn read_tree(
    root: &Path,
    dir: &Path,
    excluded: &[String],
    out: &mut Vec<NamedContent>,
) -> Result<(), String> {
    let unreadable = |path: &Path, err: std::io::Error| {
        format!("could not read {} for a fingerprint: {err}", path.display())
    };
    let mut entries = fs::read_dir(dir)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|err| unreadable(dir, err))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let relative = relative_name(root, &path);
        if entry.file_name().as_encoded_bytes().starts_with(b".")
            || excluded
                .iter()
                .any(|excluded| excluded.as_bytes() == relative)
        {
            continue;
        }
        let is_dir = fs::metadata(&path)
            .map_err(|err| unreadable(&path, err))?
            .is_dir();
        if is_dir {
            if !(path.join("Cargo.toml").is_file() || path.join("CACHEDIR.TAG").is_file()) {
                read_tree(root, &path, excluded, out)?;
            }
        } else {
            let content = fs::read(&path).map_err(|err| unreadable(&path, err))?;
            out.push((relative, content));
        }
    }
    Ok(())
}

/// `path` relative to `root`, `/`-separated whatever the platform, each
/// component's bytes as the platform encodes them.
fn relative_name(root: &Path, path: &Path) -> Vec<u8> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .map(|c| c.as_os_str().as_encoded_bytes())
        .collect::<Vec<_>>()
        .join(&b'/')
}

/// Whether an environment variable can change a fixture's result.
///
/// Anything read by cargo, rustc, cc, a compiler, linker or sanitizer, or by
/// autocxx. Erring wide: an irrelevant variable costs a rebuild, a missing one
/// a wrong skip. Left out are those which only shape output - logs,
/// backtraces, the test runner's threads - and those which differ between two
/// identical runs (`CARGO_MAKEFLAGS` names jobserver handles) or name where
/// output goes. `CI` refuses the mode outright. `PATH` is in: it picks the
/// linker, the archiver and, on Windows, the libraries a fixture loads.
///
/// `CARGO_MANIFEST_DIR` and `CARGO_MANIFEST_PATH` are out: cargo sets them to
/// where this harness is, and the harness's content is hashed under its name
/// in the workspace.
fn relevant_env_name(name: &str) -> bool {
    const PREFIXES: [&str; 26] = [
        "RUST",
        "CARGO",
        "CC",
        "CXX",
        "CFLAGS",
        "CPPFLAGS",
        "LDFLAGS",
        "AR",
        "AUTOCXX",
        "BINDGEN",
        "CLANG",
        "LIBCLANG",
        "LLVM",
        "ASAN",
        "LSAN",
        "UBSAN",
        "MSAN",
        "TSAN",
        "SDKROOT",
        "DEVELOPER_DIR",
        "MACOSX_",
        "LD_",
        "DYLD_",
        "VSCMD_",
        "WINDOWSSDK",
        "UCRT",
    ];
    const NAMES: [&str; 11] = [
        "PATH",
        "CPATH",
        "C_INCLUDE_PATH",
        "CPLUS_INCLUDE_PATH",
        "LIBRARY_PATH",
        "INCLUDE",
        "LIB",
        "LIBPATH",
        "VCINSTALLDIR",
        "VCTOOLSINSTALLDIR",
        "VSINSTALLDIR",
    ];
    const IGNORED: [&str; 11] = [
        STORE_VAR,
        "AUTOCXX_FIXTURE_LANES",
        "CARGO_MAKEFLAGS",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_TARGET_DIR",
        "RUST_LOG",
        "RUST_LOG_STYLE",
        "RUST_BACKTRACE",
        "RUST_LIB_BACKTRACE",
        "RUST_TEST_THREADS",
    ];
    // Windows' names are case-insensitive.
    let name = name.to_ascii_uppercase();
    !IGNORED.contains(&name.as_str())
        && !name.starts_with("RUST_TEST_")
        && (NAMES.contains(&name.as_str()) || PREFIXES.iter().any(|p| name.starts_with(p)))
}

/// The relevant variables of `vars`, in name order.
fn relevant_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut relevant: Vec<_> = vars
        .filter(|(name, _)| relevant_env_name(&name.to_string_lossy()))
        .collect();
    relevant.sort();
    relevant
}

/// The labelled parts of variable `name`'s `value` which go into the
/// fingerprint.
///
/// One of [`LIBRARY_PATH_VARS`] is split into its entries, and an entry in
/// `target_dir` is named relative to it under its own label: cargo adds
/// `deps` and the like there, wherever the target directory is. Every other
/// entry, and every other variable, is hashed as it is.
fn env_value_parts(name: &OsStr, value: &OsStr, target_dir: &Path) -> Vec<(&'static str, Vec<u8>)> {
    if !LIBRARY_PATH_VARS
        .iter()
        .any(|list| name.eq_ignore_ascii_case(list))
    {
        return vec![("env value", value.as_encoded_bytes().to_vec())];
    }
    std::env::split_paths(value)
        .map(|entry| {
            entry
                .strip_prefix(target_dir)
                .ok()
                .filter(|_| target_dir.is_absolute())
                .map_or_else(
                    || ("env entry", entry.as_os_str().as_encoded_bytes().to_vec()),
                    |inside| {
                        (
                            "env entry in target dir",
                            relative_name(Path::new(""), inside),
                        )
                    },
                )
        })
        .collect()
}

/// What `program args` prints and how it exits.
fn tool_output(program: &OsStr, args: &[&str], dir: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = command.output().map_err(|err| {
        format!(
            "could not run {} to identify it for a fingerprint: {err}",
            Path::new(program).display()
        )
    })?;
    let mut identity = output.stdout;
    identity.extend_from_slice(&output.stderr);
    identity.extend_from_slice(output.status.to_string().as_bytes());
    Ok(identity)
}

/// The directories whose content is in the global component, each with the
/// entries its manifest excludes.
fn source_roots() -> Result<Vec<(PathBuf, Vec<String>)>, String> {
    let mut roots = path_packages()?;
    // The harness, less the tests' own inputs - see the module documentation.
    roots.push((
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        vec!["tests".to_owned()],
    ));
    for (root, excluded) in &mut roots {
        excluded.extend(manifest_excludes(root)?);
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// The directories of the packages built from source in the fixture's
/// dependency graph.
fn path_packages() -> Result<Vec<(PathBuf, Vec<String>)>, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version=1", "--offline"])
        .current_dir(FIXTURE_PACKAGE_DIR)
        .output()
        .map_err(|err| {
            format!(
                "could not run {} metadata: {err}",
                Path::new(&cargo).display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "`cargo metadata` in {FIXTURE_PACKAGE_DIR} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("`cargo metadata` was not readable JSON: {err}"))?;
    path_packages_of(&metadata)
}

/// [`path_packages`], from `cargo metadata` run in the fixture package.
fn path_packages_of(metadata: &serde_json::Value) -> Result<Vec<(PathBuf, Vec<String>)>, String> {
    let malformed = || "`cargo metadata` did not describe a dependency graph".to_owned();
    let packages = metadata["packages"].as_array().ok_or_else(malformed)?;
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or_else(malformed)?;
    let fixture_manifest = Path::new(FIXTURE_PACKAGE_DIR).join("Cargo.toml");
    let package = |id: &serde_json::Value| packages.iter().find(|p| p["id"] == *id);
    let start = packages
        .iter()
        .find(|p| p["manifest_path"].as_str().map(Path::new) == Some(fixture_manifest.as_path()))
        .ok_or_else(|| {
            format!(
                "`cargo metadata` did not list {}",
                fixture_manifest.display()
            )
        })?;
    let mut seen = vec![start["id"].clone()];
    let mut next = 0;
    while let Some(id) = seen.get(next).cloned() {
        next += 1;
        let node = nodes.iter().find(|n| n["id"] == id).ok_or_else(malformed)?;
        for dependency in node["dependencies"].as_array().ok_or_else(malformed)? {
            if !seen.contains(dependency) {
                seen.push(dependency.clone());
            }
        }
    }
    let mut roots = Vec::new();
    for id in &seen {
        let package = package(id).ok_or_else(malformed)?;
        if !package["source"].is_null() {
            continue;
        }
        let manifest = package["manifest_path"].as_str().ok_or_else(malformed)?;
        let dir = Path::new(manifest).parent().ok_or_else(malformed)?;
        roots.push((dir.to_owned(), Vec::new()));
    }
    Ok(roots)
}

/// The entries of `dir`'s manifest's `package.exclude` which are plain paths.
/// A glob is left out of the list, so what it matches stays in the fingerprint.
fn manifest_excludes(dir: &Path) -> Result<Vec<String>, String> {
    let path = dir.join("Cargo.toml");
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("could not read {}: {err}", path.display()))?;
    let manifest: Table = text
        .parse()
        .map_err(|err| format!("{} is not TOML: {err}", path.display()))?;
    let excludes = manifest
        .get("package")
        .and_then(|p| p.get("exclude"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .filter(|entry| !entry.contains(['*', '?', '[', '!']))
                .map(|entry| entry.trim_matches('/').to_owned())
                .collect()
        });
    Ok(excludes.unwrap_or_default())
}

/// Path and content of every cargo configuration file which applies to a
/// cargo run in any of `dirs`: those in `.cargo` in each directory and its
/// ancestors, and in `cargo_home`. Each once, in the order found.
fn cargo_configs(dirs: &[&Path], cargo_home: Option<&Path>) -> Result<Vec<NamedContent>, String> {
    let candidates = dirs
        .iter()
        .flat_map(|dir| dir.ancestors())
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home.map(Path::to_owned))
        .flat_map(|dir| [dir.join("config.toml"), dir.join("config")]);
    let mut configs: Vec<NamedContent> = Vec::new();
    for path in candidates {
        let name = path.as_os_str().as_encoded_bytes().to_vec();
        if !path.is_file() || configs.iter().any(|(seen, _)| *seen == name) {
            continue;
        }
        let content = fs::read(&path)
            .map_err(|err| format!("could not read {} for a fingerprint: {err}", path.display()))?;
        configs.push((name, content));
    }
    Ok(configs)
}

/// The fingerprint's global component - see the module documentation.
fn global_component() -> Result<Digest32, String> {
    let workspace = &workspace_dirs().root;
    let mut framed = Framed::new();
    for (root, excluded) in source_roots()? {
        let mut files = Vec::new();
        read_tree(&root, &root, &excluded, &mut files)?;
        framed.field("package", &relative_name(workspace, &root));
        for (path, content) in files {
            framed.field("file", &path);
            framed.field("content", &content);
        }
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")));
    for (path, content) in cargo_configs(&[workspace, &lanes_root()], cargo_home.as_deref())? {
        framed.field("cargo config", &path);
        framed.field("cargo config content", &content);
    }
    let lock = workspace.join("Cargo.lock");
    let lock =
        fs::read(&lock).map_err(|err| format!("could not read {}: {err}", lock.display()))?;
    framed.field("Cargo.lock", &lock);
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    framed.field("rustc", &tool_output(&rustc, &["-vV"], Some(workspace))?);
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    framed.field("cargo", &tool_output(&cargo, &["-V"], Some(workspace))?);
    framed.field("target", target_triple().as_bytes());
    for (name, value) in relevant_env(std::env::vars_os()) {
        framed.field("env", name.as_encoded_bytes());
        for (label, part) in env_value_parts(&name, &value, &workspace_dirs().target_dir) {
            framed.field(label, &part);
        }
    }
    Ok(framed.finish())
}

#[cfg(test)]
mod tests {
    use super::{
        cargo_configs, env_value_parts, external_sources, finish, read_tree, relative_name,
        relevant_env, relevant_env_name, replace_bytes, store_dir, Digest32, Snapshot, Store,
        STORE_VAR, TEST_DIR_PLACEHOLDER,
    };
    use std::{
        ffi::{OsStr, OsString},
        path::{Path, PathBuf},
    };

    fn snapshot() -> Snapshot {
        Snapshot {
            wrappers_forced: false,
            files: vec![
                ("input.h".into(), b"#pragma once\nstruct A {};".to_vec()),
                (
                    "input.rs".into(),
                    b"include_cpp! { generate!(\"A\") }".to_vec(),
                ),
                ("target/rs/gen.rs".into(), b"pub struct A;".to_vec()),
            ],
            compiler_command: vec![b"c++".to_vec(), b"-std=c++14".to_vec()],
            compiler_env: vec![(b"INCLUDE".to_vec(), b"x".to_vec())],
            compiler_identity: b"clang version 1".to_vec(),
            sources: vec![b"<fixture dir>/input.cxx".to_vec()],
            external_sources: vec![(b"/elsewhere/helper.cc".to_vec(), b"int x;".to_vec())],
            rustflags: vec![b"-Cdebuginfo=1".to_vec()],
        }
    }

    const GLOBAL: Digest32 = [7; 32];

    /// Each way of changing exactly one input of a fingerprint.
    fn one_change_each() -> Vec<(&'static str, Snapshot, Digest32)> {
        let changed = |what: &'static str, change: fn(&mut Snapshot)| {
            let mut s = snapshot();
            change(&mut s);
            (what, s, GLOBAL)
        };
        let mut other_global = GLOBAL;
        other_global[31] ^= 1;
        vec![
            changed("header", |s| s.files[0].1.push(b' ')),
            changed("Rust and directives", |s| s.files[1].1.push(b' ')),
            changed("a generated byte", |s| s.files[2].1[0] ^= 1),
            changed("a file's name", |s| s.files[2].0.push(b'x')),
            changed("an extra file", |s| {
                s.files.push(("input.cxx".into(), Vec::new()));
            }),
            changed("a C++ flag", |s| s.compiler_command.push(b"-DX".to_vec())),
            changed("the compiler", |s| s.compiler_command[0] = b"g++".to_vec()),
            changed("the compiler's env", |s| s.compiler_env[0].1.push(b'y')),
            changed("the compiler's version", |s| s.compiler_identity.push(b'2')),
            changed("a source", |s| s.sources.push(b"b.cc".to_vec())),
            changed("an external source's content", |s| {
                s.external_sources[0].1.push(b' ');
            }),
            changed("a rustc flag", |s| {
                s.rustflags.push(b"-Zsanitizer=address".to_vec());
            }),
            changed("the wrapper mode", |s| s.wrappers_forced = true),
            ("the global component", snapshot(), other_global),
        ]
    }

    #[test]
    fn the_same_inputs_make_the_same_fingerprint() {
        assert_eq!(snapshot().digest(&GLOBAL), snapshot().digest(&GLOBAL));
    }

    #[test]
    fn any_one_input_changed_makes_a_different_fingerprint() {
        let original = snapshot().digest(&GLOBAL);
        let mut seen = vec![original];
        for (what, s, global) in one_change_each() {
            let digest = s.digest(&global);
            assert!(!seen.contains(&digest), "changing {what} was not noticed");
            seen.push(digest);
        }
    }

    /// Fields are framed: moving a byte from one field to the next is a change.
    #[test]
    fn a_boundary_between_fields_is_part_of_the_fingerprint() {
        let mut moved = snapshot();
        moved.compiler_command = vec![b"c++-".to_vec(), b"std=c++14".to_vec()];
        assert_ne!(moved.digest(&GLOBAL), snapshot().digest(&GLOBAL));
    }

    #[test]
    fn the_fixture_directory_is_replaced_wherever_it_appears() {
        assert_eq!(
            replace_bytes(b"-I/tmp/a -o /tmp/a/x", b"/tmp/a", TEST_DIR_PLACEHOLDER),
            b"-I<fixture dir> -o <fixture dir>/x"
        );
        assert_eq!(replace_bytes(b"abc", b"", b"x"), b"abc");
    }

    #[test]
    fn the_mode_is_refused_when_ci_is_set() {
        let default = || PathBuf::from("/never");
        let err = store_dir(Some("default".into()), true, default)
            .expect_err("the mode was allowed under CI");
        assert!(err.contains("CI") && err.contains(STORE_VAR), "{err}");
    }

    #[test]
    fn the_mode_is_off_unless_asked_for_and_needs_a_usable_store() {
        let default = || PathBuf::from("/default");
        assert_eq!(store_dir(None, true, default), Ok(None));
        assert_eq!(store_dir(None, false, default), Ok(None));
        assert_eq!(
            store_dir(Some("default".into()), false, default),
            Ok(Some(PathBuf::from("/default")))
        );
        let absolute = std::env::temp_dir().join("fingerprints");
        assert_eq!(
            store_dir(Some(absolute.clone().into()), false, default),
            Ok(Some(absolute))
        );
        assert!(store_dir(Some("relative".into()), false, default).is_err());
        assert!(store_dir(Some(OsString::new()), false, default).is_err());
    }

    #[test]
    fn a_failed_fixture_is_not_recorded_and_a_passed_one_is() {
        let dir = tempfile::tempdir().expect("no temporary directory");
        let store = Store::open(dir.path(), GLOBAL).expect("the store did not open");
        let failed = [1; 32];
        let passed = [2; 32];
        finish(&store, &failed, "t::failed", false).expect("reporting failed");
        finish(&store, &passed, "t::passed", true).expect("recording failed");
        assert!(!store.has_passed(&failed));
        assert!(store.has_passed(&passed));
        let runs: Vec<_> = std::fs::read_dir(dir.path().join("runs"))
            .expect("no runs directory")
            .collect::<Result<_, _>>()
            .expect("unreadable runs directory");
        assert_eq!(runs.len(), 1);
        let report = std::fs::read_to_string(runs[0].path()).expect("unreadable report");
        assert!(report.starts_with("failed\tt::failed\t0101"), "{report}");
        assert!(report.contains("\npassed\tt::passed\t0202"), "{report}");
    }

    /// Writers of the same and of different entries at once, through one store
    /// and through several, as parallel tests and two test processes would.
    #[test]
    fn the_store_survives_concurrent_writers() {
        let dir = tempfile::tempdir().expect("no temporary directory");
        let stores: Vec<_> = (0..4)
            .map(|_| Store::open(dir.path(), GLOBAL).expect("the store did not open"))
            .collect();
        std::thread::scope(|scope| {
            for (n, store) in stores.iter().cycle().take(32).enumerate() {
                scope.spawn(move || {
                    for entry in 0..64_u8 {
                        let digest = [entry; 32];
                        finish(store, &digest, &format!("t::{n}"), true).expect("recording failed");
                    }
                });
            }
        });
        let mut names: Vec<_> = std::fs::read_dir(dir.path().join("passed"))
            .expect("no passed directory")
            .map(|entry| entry.expect("unreadable entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names.len(), 64, "{names:?}");
        for entry in 0..64_u8 {
            assert!(stores[0].has_passed(&[entry; 32]));
        }
        let lines: usize = std::fs::read_dir(dir.path().join("runs"))
            .expect("no runs directory")
            .map(|run| {
                std::fs::read_to_string(run.expect("unreadable run").path())
                    .expect("unreadable report")
                    .lines()
                    .inspect(|line| assert!(line.starts_with("passed\tt::"), "{line}"))
                    .count()
            })
            .sum();
        assert_eq!(lines, 32 * 64);
    }

    #[test]
    fn variables_which_only_shape_output_are_left_out() {
        for name in [
            "RUSTFLAGS",
            "CXXFLAGS",
            "CXX",
            "AUTOCXX_ASAN",
            "ASAN_OPTIONS",
            "lib",
            "PATH",
            "Path",
        ] {
            assert!(relevant_env_name(name), "{name}");
        }
        for name in [
            "RUST_LOG",
            "RUST_BACKTRACE",
            "RUST_TEST_THREADS",
            "CARGO_MAKEFLAGS",
            STORE_VAR,
            "HOME",
            "TERM",
        ] {
            assert!(!relevant_env_name(name), "{name}");
        }
        let vars = [("RUST_LOG", "x"), ("RUSTFLAGS", "-Cy"), ("CC", "cc")]
            .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let kept: Vec<_> = relevant_env(vars.into_iter())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(kept, ["CC", "RUSTFLAGS"]);
    }

    #[test]
    fn where_the_harness_is_is_left_out() {
        for name in [
            "CARGO_MANIFEST_DIR",
            "CARGO_MANIFEST_PATH",
            "CARGO_TARGET_DIR",
        ] {
            assert!(!relevant_env_name(name), "{name}");
        }
        for name in [
            "CARGO",
            "CARGO_HOME",
            "CARGO_PKG_NAME",
            "CARGO_MANIFEST_LINKS",
        ] {
            assert!(relevant_env_name(name), "{name}");
        }
    }

    /// `value`'s parts with `target` as the target directory, the entries
    /// joined into one search path.
    fn parts(name: &str, entries: &[PathBuf], target: &Path) -> Vec<(&'static str, Vec<u8>)> {
        let value = std::env::join_paths(entries).expect("entries cannot be joined");
        env_value_parts(OsStr::new(name), &value, target)
    }

    /// Two checkouts, each with its own target directory, and a search path
    /// as cargo leaves it in each.
    fn two_roots() -> [(PathBuf, Vec<PathBuf>); 2] {
        let system = std::env::temp_dir().join("system").join("lib");
        ["one", "two"].map(|checkout| {
            let target = std::env::temp_dir().join(checkout).join("target-dir");
            let entries = vec![
                target.join("debug"),
                target.join("debug").join("deps"),
                system.clone(),
            ];
            (target, entries)
        })
    }

    #[test]
    fn target_dir_entries_of_a_search_path_do_not_depend_on_where_it_is() {
        let [(one, in_one), (two, in_two)] = two_roots();
        for name in [
            "PATH",
            "Path",
            "LD_LIBRARY_PATH",
            "DYLD_FALLBACK_LIBRARY_PATH",
            "DYLD_LIBRARY_PATH",
            "LIBPATH",
        ] {
            let from_one = parts(name, &in_one, &one);
            assert_eq!(from_one, parts(name, &in_two, &two), "{name}");
            assert_eq!(
                from_one,
                [
                    ("env entry in target dir", b"debug".to_vec()),
                    ("env entry in target dir", b"debug/deps".to_vec()),
                    (
                        "env entry",
                        in_one[2].as_os_str().as_encoded_bytes().to_vec()
                    ),
                ],
                "{name}"
            );
        }
    }

    #[test]
    fn other_entries_of_a_search_path_are_kept() {
        let [(one, in_one), (two, mut in_two)] = two_roots();
        let reference = parts("PATH", &in_one, &one);
        in_two.push(std::env::temp_dir().join("foreign"));
        assert_ne!(reference, parts("PATH", &in_two, &two));
        // Not in the target directory, only beside it with the same prefix.
        let mut beside = in_one.clone();
        beside[0] = one.with_file_name("target-dir2").join("debug");
        assert_ne!(reference, parts("PATH", &beside, &one));
        // Order is kept.
        let mut swapped = in_one.clone();
        swapped.swap(0, 2);
        assert_ne!(reference, parts("PATH", &swapped, &one));
        // The checkout's own entry, outside the target directory, stays whole.
        let mut checkout = in_one;
        checkout.push(one.with_file_name("tools"));
        let mut other_checkout = in_two;
        other_checkout.pop();
        other_checkout.push(two.with_file_name("tools"));
        assert_ne!(
            parts("PATH", &checkout, &one),
            parts("PATH", &other_checkout, &two)
        );
    }

    /// A relative target directory, which cargo never reports, matches nothing.
    #[test]
    fn only_an_absolute_target_dir_is_replaced() {
        let entries = [PathBuf::from("t").join("debug")];
        assert_eq!(
            parts("PATH", &entries, Path::new("t")),
            [(
                "env entry",
                entries[0].as_os_str().as_encoded_bytes().to_vec()
            )]
        );
    }

    /// Variables other than search paths are hashed whole, a target directory
    /// in them included.
    #[test]
    fn other_variables_are_hashed_as_they_are() {
        let [(one, _), (two, _)] = two_roots();
        let flags = |target: &Path| {
            let mut value = OsString::from("-L");
            value.push(target.join("debug"));
            env_value_parts(OsStr::new("RUSTFLAGS"), &value, target)
        };
        assert_ne!(flags(&one), flags(&two));
        assert_eq!(flags(&one).len(), 1);
        assert_eq!(flags(&one)[0].0, "env value");
    }

    #[test]
    fn a_package_is_read_without_what_it_excludes_or_contains() {
        let dir = tempfile::tempdir().expect("no temporary directory");
        let root = dir.path();
        let write = |path: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a file has a parent"))
                .expect("no directory");
            std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("unwritable");
        };
        for path in [
            "Cargo.toml",
            "src/lib.rs",
            "src/deep/mod.rs",
            ".git/HEAD",
            "book/index.md",
            "nested/Cargo.toml",
            "nested/src/lib.rs",
            "target/CACHEDIR.TAG",
            "target/debug/x",
        ] {
            write(path);
        }
        let mut files = Vec::new();
        read_tree(root, root, &["book".to_owned()], &mut files).expect("unreadable tree");
        let names: Vec<_> = files.iter().map(|(name, _)| name.as_slice()).collect();
        assert_eq!(
            names,
            [&b"Cargo.toml"[..], b"src/deep/mod.rs", b"src/lib.rs"]
        );
    }

    /// A source outside the fixture's directory is covered by its content;
    /// one inside is left to the fixture's files.
    #[test]
    fn a_source_outside_the_fixture_is_read() {
        let dir = tempfile::tempdir().expect("no temporary directory");
        let fixture = dir.path().join("fixture");
        let inside = fixture.join("input.cxx");
        let outside = dir.path().join("helper.cc");
        std::fs::create_dir(&fixture).expect("no fixture directory");
        std::fs::write(&inside, "inside").expect("unwritable");
        std::fs::write(&outside, "outside").expect("unwritable");
        let read = external_sources(&fixture, [inside.as_path(), outside.as_path()].into_iter())
            .expect("sources unreadable");
        assert_eq!(
            read,
            [(
                outside.as_os_str().as_encoded_bytes().to_vec(),
                b"outside".to_vec()
            )]
        );
        let missing = dir.path().join("missing.cc");
        let err = external_sources(&fixture, std::iter::once(missing.as_path()))
            .expect_err("a missing source was not reported");
        assert!(err.contains("missing.cc"), "{err}");
    }

    /// Configuration above any of the directories and in cargo's home is
    /// found, each file once, and absent files add nothing.
    #[test]
    fn cargo_configuration_is_found_wherever_cargo_would_look() {
        let dir = tempfile::tempdir().expect("no temporary directory");
        let root = dir.path();
        let write = |path: &Path, content: &str| {
            std::fs::create_dir_all(path.parent().expect("a file has a parent"))
                .expect("no directory");
            std::fs::write(path, content).expect("unwritable");
        };
        let workspace = root.join("ws");
        let lanes = workspace.join("target").join("tests").join("fixture-lanes");
        let home = root.join("home");
        let above = root.join(".cargo").join("config.toml");
        let legacy = workspace.join(".cargo").join("config");
        let in_home = home.join("config.toml");
        std::fs::create_dir_all(&lanes).expect("no directory");
        let found = |home: Option<&Path>| {
            cargo_configs(&[&workspace, &lanes], home)
                .expect("configuration unreadable")
                .into_iter()
                .map(|(path, _)| path)
                .collect::<Vec<_>>()
        };
        let name = |path: &Path| path.as_os_str().as_encoded_bytes().to_vec();
        let ours = |found: &[Vec<u8>]| {
            found
                .iter()
                .filter(|path| path.starts_with(root.as_os_str().as_encoded_bytes()))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(ours(&found(Some(&home))), Vec::<Vec<u8>>::new());
        write(&above, "[build]");
        write(&legacy, "[build]");
        write(&in_home, "[build]");
        let with_home = found(Some(&home));
        let without_home = found(None);
        // Only those under the temporary directory: one above it may hold
        // configuration of its own.
        assert_eq!(
            ours(&with_home),
            [name(&legacy), name(&above), name(&in_home)]
        );
        assert_eq!(ours(&without_home), [name(&legacy), name(&above)]);
        assert_eq!(
            with_home.len(),
            with_home
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            "a file was listed twice: {with_home:?}"
        );
        let before = cargo_configs(&[&workspace], None).expect("configuration unreadable");
        write(&above, "[target.x]\nlinker = \"none\"");
        let after = cargo_configs(&[&workspace], None).expect("configuration unreadable");
        assert_ne!(before, after);
    }

    /// Names which are not Unicode stay distinct, where a lossy conversion
    /// would turn both into the same replacement character.
    #[cfg(unix)]
    #[test]
    fn names_which_are_not_unicode_stay_distinct() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let root = Path::new("/r");
        let one = root.join(OsStr::from_bytes(b"a\xff")).join("x");
        let other = root.join(OsStr::from_bytes(b"a\xfe")).join("x");
        assert_eq!(relative_name(root, &one), b"a\xff/x");
        assert_ne!(relative_name(root, &one), relative_name(root, &other));
    }

    /// As on unix, for unpaired surrogates.
    #[cfg(windows)]
    #[test]
    fn names_which_are_not_unicode_stay_distinct() {
        use std::os::windows::ffi::OsStringExt;
        let root = Path::new("C:\\r");
        let one = root.join(OsString::from_wide(&[0x61, 0xD800])).join("x");
        let other = root.join(OsString::from_wide(&[0x61, 0xD801])).join("x");
        assert_ne!(relative_name(root, &one), relative_name(root, &other));
    }

    #[test]
    fn a_relative_name_is_slash_separated() {
        let root = Path::new("r");
        assert_eq!(relative_name(root, &root.join("a").join("b.rs")), b"a/b.rs");
    }
}
