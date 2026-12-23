// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, OnceLock, PoisonError},
};

use autocxx_engine::{
    add_sanitizer_flags, Builder, BuilderBuild, BuilderContext, BuilderError,
    RebuildDependencyRecorder, HEADER,
};
use log::info;
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, TokenStreamExt};
use syn::Token;
use tempfile::{tempdir, TempDir};

// Declared for the fixtures, which build offline: see the manifest.
use autocxx as _;
use cxx as _;
use link_cplusplus as _;
use static_assertions as _;

mod fingerprint;
mod fixture;

const KEEP_TEMPDIRS: bool = false;

/// What the suite logs when `RUST_LOG` says nothing - `env_logger`'s
/// default-filter spec, in `env_logger`'s own syntax, and overridden entirely by
/// `RUST_LOG` the moment anyone sets it.
///
/// The bare `warn` is the level everything gets; the named directives raise or
/// lower particular crates, longest name winning, so `autocxx` covers
/// autocxx's own crates - the engine, the parser, this harness - and
/// `autocxx_engine::vendored_bindgen` then overrules it for bindgen, which is
/// a module of the engine rather than a crate of its own.
///
/// Which it has to, because bindgen is where the noise is. Running the suite
/// produces something like eighty-five thousand WARN lines from it and about
/// five hundred INFO lines from everything else: "invalid type", "could not
/// resolve type reference, falling back to opaque blob", "unhandled comp
/// member (kind `FriendDecl`)", almost all of it bindgen's running commentary on
/// parsing the C++ standard library, which autocxx deliberately does not try to
/// bind. A test which fails is then reported somewhere inside a hundred
/// thousand lines of that. Nothing is being swept away permanently:
/// `RUST_LOG=autocxx_engine::vendored_bindgen=warn` puts it all back for anyone
/// who wants it, which is the right way round, because it is worth reading when
/// you are debugging bindgen and worth nothing when you are not.
const DEFAULT_LOG_FILTER: &str = "warn,autocxx=info,autocxx_engine::vendored_bindgen=error";

/// Installs the logger which the suite's own `info!` output goes through.
///
/// Called at each entry point rather than declared on the tests, because
/// `test_log`'s equivalent - `#[test_log::test(default_log_filter = "...")]` -
/// is an argument to the attribute, and there are over six hundred of those.
fn init_logging() {
    // `try_init`, and the result deliberately dropped: only one logger can be
    // installed for the process, so all but one call here is going to lose -
    // to another test running in parallel, which asks for the same thing, or
    // to the mdbook preprocessor, which installs its own (at env_logger's
    // stock `error` default) before it ever calls [`doctest`].
    let _ = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(DEFAULT_LOG_FILTER),
    )
    .is_test(true)
    .try_init();
}

/// API to run a documentation test. Panics if the test fails.
/// Guarantees not to emit anything to stdout and so can be run in an mdbook context.
///
/// Writes nothing into this process's environment: the mdbook preprocessor
/// calls this from several threads at once.
///
/// # Errors
///
/// Returns a [`TestError`] naming the step which failed: generating the
/// bindings, building the C++ or the Rust, or a check of the generated code.
pub fn doctest(cxx_code: &str, header_code: &str, rust_code: TokenStream) -> Result<(), TestError> {
    doctest_with_std(cxx_code, header_code, rust_code, None)
}

/// As [`doctest`], for an example which needs a C++ standard other than the
/// C++14 the rest of the book is built at - `Some("c++17")` for one which
/// mentions `std::string_view`, say.
///
/// Both halves of the build are told, since nothing else makes them agree.
///
/// # Errors
///
/// Returns a [`TestError`] naming the step which failed: generating the
/// bindings, building the C++ or the Rust, or a check of the generated code.
pub fn doctest_with_std(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    cpp_std: Option<&'static str>,
) -> Result<(), TestError> {
    do_run_test_manual(
        cxx_code,
        header_code,
        rust_code,
        cpp_std.map(|std| Box::new(DoctestStd(std)) as BuilderModifier),
        None,
    )
}

/// A C++ standard for both halves of a book example's build.
struct DoctestStd(&'static str);

impl BuilderModifierFns for DoctestStd {
    fn modify_autocxx_builder<'a>(
        &self,
        builder: Builder<'a, TestBuilderContext>,
    ) -> Builder<'a, TestBuilderContext> {
        builder.extra_clang_args(&[&format!("-std={}", self.0)])
    }

    fn modify_cc_builder<'a>(&self, builder: &'a mut cc::Build) -> &'a mut cc::Build {
        builder.std(self.0)
    }
}

/// The triple `configure_builder` hands cc as both host and target.
///
/// What the `rustc` on `PATH` targets by default, reassembled by `rust_info`
/// from `rustc --print cfg` - not the triple this harness was itself compiled
/// for, which is a different thing wherever the two disagree. It is the answer
/// cc is given, though, so the compiler cc then picks and the flag spellings
/// chosen below are decided by one and the same triple.
///
/// Read once: `rust_info` answers by running `rustc` twice, and there is a
/// fixture build per test. Loud if rustc does not answer, because the spelling
/// of every flag below depends on what it says.
fn target_triple() -> &'static str {
    static TRIPLE: OnceLock<String> = OnceLock::new();
    TRIPLE
        .get_or_init(|| {
            rust_info::get()
                .target_triple
                .expect("rustc reported no target triple")
        })
        .as_str()
}

/// Whether flags for `target` take cl.exe's spellings rather than gcc's.
///
/// A statement about the target, not a guarantee about the compiler: `CXX` can
/// point an MSVC target at something else, and clang-cl is cl-spelled without
/// being cl. Nothing in this repo or its CI does either, and the alternative is
/// worse - see [`make_msvc_warning_scope`].
///
/// One definition, because the decisions it drives have to agree with each
/// other: see [`warnings_are_errors_flag`] and [`make_msvc_warning_scope`].
fn target_is_msvc(target: &str) -> bool {
    target.contains("msvc")
}

/// Warnings are errors, in `target`'s compiler's spelling. cl.exe took until
/// 2026 to get its half: the fixtures produced thirty-two warnings at /W4, all
/// their own doing, none from the generated C++, from cxx, or from the standard
/// library except where a fixture reaches into it. Twelve C4458 and a C4100
/// were simply fixed. The survivors describe shapes that ARE the test (a matrix
/// of deleted destructors, C4624; a nameless struct, C4201) and are scoped off
/// at their own fixtures by [`make_msvc_warning_scope`]. Two have since left
/// that list: C4408 when the anonymous struct in a reduction was given a data
/// member, which cost the bindings nothing, and C5205 (deleting an abstract
/// class, clang's -Wdelete-abstract-non-virtual-dtor) when autocxx stopped
/// generating the deleting path for such a class at all; that one was never
/// about the fixture. Each remaining scope is worth re-asking that question of.
/// The D9002 command-line warnings that also stood in the way died when flags
/// started being spelled per compiler family.
fn warnings_are_errors_flag(target: &str) -> &'static str {
    if target_is_msvc(target) {
        "/WX"
    } else {
        "-Werror"
    }
}

/// Scope one cl.exe warning off one fixture's build, named by the number cl
/// reports it under: `make_msvc_warning_scope(&[4250])` for C4250.
///
/// For a warning which *is* the proposition its fixture asserts, so that no
/// version of the header both makes the point and stays quiet. Nothing is
/// suppressed anywhere else, and nothing is hidden from the other compilers:
/// no clang or gcc warning needs this treatment today, because at `-Wall
/// -Werror` the fixtures are quiet.
///
/// `flag`, decided by the target, and deliberately not `flag_if_supported`:
/// the suite compiles with warnings fatal (`warnings_are_errors_flag`), so a
/// scope that fails to arrive fails the fixture. `flag_if_supported` resolves a
/// flag by running a probe compile of its own and reads any failure to *run*
/// that probe - a spawn lost to a concurrent suite, an unwritable scratch
/// directory - as "unsupported", dropping the flag and saying nothing about
/// having dropped it (cc's `is_flag_supported_inner(..).unwrap_or(false)`; a
/// `cargo:warning` about compiler detection may land nearby, naming no flag).
/// On the MSVC leg
/// that silently dropped the C4250 scope from two virtual-diamond fixtures on
/// separate runs, leaving `/WX` to make each fixture's own declared warning
/// fatal. Deciding from the target instead keeps the scope and the `/WX` it
/// answers to in step; no probe could be made to agree with `/WX` at all.
#[must_use]
pub fn make_msvc_warning_scope(warnings: &[u32]) -> Option<BuilderModifier> {
    Some(Box::new(MsvcWarningScope(msvc_warning_scope_flags(
        warnings,
        target_triple(),
    ))))
}

/// What [`make_msvc_warning_scope`] contributes to a build for `target`: cl's
/// spelling, and nothing at all where cl is not the compiler - gcc and clang
/// read `/wd4250` as the name of a file to compile.
fn msvc_warning_scope_flags(warnings: &[u32], target: &str) -> Vec<String> {
    if target_is_msvc(target) {
        warnings.iter().map(|w| format!("/wd{w}")).collect()
    } else {
        Vec::new()
    }
}

struct MsvcWarningScope(Vec<String>);

impl BuilderModifierFns for MsvcWarningScope {
    fn modify_autocxx_builder<'a>(
        &self,
        builder: Builder<'a, TestBuilderContext>,
    ) -> Builder<'a, TestBuilderContext> {
        // bindgen is libclang, which neither parses cl's spelling nor treats
        // warnings as errors.
        builder
    }

    fn modify_cc_builder<'a>(&self, mut builder: &'a mut cc::Build) -> &'a mut cc::Build {
        for flag in &self.0 {
            builder = builder.flag(flag);
        }
        builder
    }
}

fn configure_builder(b: &mut BuilderBuild) -> &mut BuilderBuild {
    let target = target_triple();
    b.host(target)
        .target(target)
        .opt_level(1)
        // std(), not .flag("-std=c++14"): cc picks the right spelling per
        // tool family (so cl.exe no longer prints D9002 "ignoring unknown
        // option" once per fixture build), and emits it BEFORE per-test
        // modifier flags, so tests appending -std=c++17 still win.
        .std("c++14")
        // Fixtures are parsed at autocxx's default C++17 and compiled at
        // C++14 on purpose, to prove the generated code is valid C++14, so
        // the generated header's message about that mismatch is expected.
        .define("AUTOCXX_IGNORE_CPP_STANDARD_MISMATCH", None);
    // Ask cc for a warning set rather than leaving it to decide, because its
    // own choice is conditional in a way nobody would guess: it adds one only
    // when CXXFLAGS is absent from the environment. CI sets CXXFLAGS on every
    // leg of the test and examples jobs - to `/EHsc` on MSVC and to the empty
    // string elsewhere, which counts as set - so CI got nothing at all from
    // cc, while someone running the suite locally got cc's full default.
    // `warnings(true).extra_warnings(false)` is the same set whatever CXXFLAGS
    // holds: `-Wall` on gcc and clang, `/W4` on MSVC, and no `-Wextra` (which
    // MSVC has no equivalent of, so leaving it out is part of what makes the
    // two comparable).
    //
    // Asking cc to turn warnings ON, rather than off and then passing the
    // flags ourselves, which looks equivalent and is not: cc 1.2.50 made
    // `warnings(false)` emit `-w` (rust-lang/cc-rs#1633, closing
    // rust-lang/cc-rs#283 - before that release the call silently did
    // nothing), and `-w`
    // beats `-Wall -Werror` in either order on clang - an unused variable
    // compiles clean - so a lockfile bump would have silently deleted the
    // coverage this is here to pin down. This direction can only fail the
    // other way: the worst a future cc can do to it is hand us a different
    // set of warnings to obey, never none.
    //
    // What must not be done is to pass `-Wall` by hand. On gcc and clang that
    // names a curated set; cl.exe reads it as `/Wall`, which Microsoft
    // documents as every warning which is off by default - most of them fired
    // by the C++ standard library's own headers - and which put tens of
    // thousands of lines into every Windows CI log. `/W4` is the curated
    // equivalent, and is what `warnings(true)` asks for.
    b.warnings(true).extra_warnings(false);
    if target_is_msvc(target) {
        // Exception unwinding, asked for explicitly rather than through the
        // CXXFLAGS=/EHsc the CI legs set: a command-line dump on the msvc leg
        // showed the environment's flags reaching this builder's compiles in
        // the integration test process and not in autocxx-gen's cmd_test
        // process - same job, same step, same environment - so five of
        // cmd_test's compiles carried try/catch with no unwind semantics
        // (warning C4530, and termination-on-throw not guaranteed). Which
        // process drops the variable and why is unresolved; what this line
        // resolves is any compile through this harness depending on it.
        // gcc and clang enable exceptions by default, so the other branch
        // needs nothing.
        //
        // The gate is the target triple, not the compiler family cc actually
        // chose. They part company only if `CXX` is pointed at a cl-style
        // driver for a non-MSVC triple - `CXX=clang-cl` with a
        // `*-pc-windows-gnu` toolchain, where clang-cl defaults to exceptions
        // off and this branch is not taken. Nothing in this repo or its CI
        // does that; the windows-gnu leg gets MinGW g++, which has exceptions
        // on by default.
        b.flag("/EHsc");
    }
    b.flag(warnings_are_errors_flag(target));
    b
}

/// Tests for the flags a fixture's build is given, which are the harness's own
/// and so cannot be asserted from a fixture.
#[cfg(test)]
mod flag_tests {
    use super::{
        msvc_warning_scope_flags, warnings_are_errors_flag, BuilderModifierFns, MsvcWarningScope,
    };

    /// Target, the C4250 scope it should be given, and the flag that makes
    /// warnings fatal on it. One row per leg of CI.
    const CASES: [(&str, &[&str], &str); 4] = [
        ("x86_64-pc-windows-msvc", &["/wd4250"], "/WX"),
        ("x86_64-pc-windows-gnu", &[], "-Werror"),
        ("x86_64-unknown-linux-gnu", &[], "-Werror"),
        ("aarch64-apple-darwin", &[], "-Werror"),
    ];

    /// A fixture's warning scope and the flag which makes that warning fatal
    /// are one decision written in two places: a build which took only the
    /// second fails on a warning the fixture declared, and one which took only
    /// the first hands `/wd4250` to a compiler that reads it as a filename.
    ///
    /// Both sides are spelled out per target rather than compared with each
    /// other, so that a predicate which answered the same way everywhere would
    /// fail this rather than agree with itself.
    #[test]
    fn a_warning_scope_applies_to_exactly_the_builds_whose_warnings_are_fatal() {
        for (target, scope, fatal) in CASES {
            assert_eq!(
                msvc_warning_scope_flags(&[4250], target).as_slice(),
                scope,
                "{target}"
            );
            assert_eq!(warnings_are_errors_flag(target), fatal, "{target}");
        }
        assert_eq!(
            msvc_warning_scope_flags(&[4250, 4624], "x86_64-pc-windows-msvc"),
            ["/wd4250", "/wd4624"]
        );
    }

    /// The scope reaches the compiler whether or not cc could run a probe
    /// compile, which is what `flag_if_supported` would have made it depend on.
    /// Asserted against a compiler which cannot be run at all - the strongest
    /// form of that failure, and the one a probed flag leaves no trace of.
    #[test]
    fn a_warning_scope_arrives_with_no_compiler_to_probe_with() {
        let scope = MsvcWarningScope(msvc_warning_scope_flags(&[4250], "x86_64-pc-windows-msvc"));
        let mut b = cc::Build::new();
        b.cpp(true)
            .cargo_metadata(false)
            // cc reads these from the environment a build script runs in, and
            // this is a test binary.
            .opt_level(1)
            .target("x86_64-pc-windows-msvc")
            .host("x86_64-pc-windows-msvc")
            .compiler("/no-such-directory-for-this-test/cl.exe");
        scope.modify_cc_builder(&mut b);
        let args: Vec<_> = b
            .try_get_compiler()
            .expect("cc could not describe the compiler")
            .args()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "/wd4250"), "{args:?}");
    }
}

/// Environment variables telling generated code where to find its bindings, as
/// name/value pairs.
///
/// Applied to the process that builds the code, on top of a cleared set of
/// `RS_FIND_KEYS` (the `AUTOCXX_RS*` variables).
pub type RsFindEnv = Vec<(String, OsString)>;

/// Works out the [`RsFindEnv`] for a build, given the temporary directory the
/// bindings were staged into. See [`RsFindMode::Custom`].
pub type RsFindEnvFn = Box<dyn FnOnce(&Path) -> RsFindEnv>;

/// What environment variables we should set in order to tell rustc how to find
/// the Rust code.
pub enum RsFindMode {
    AutocxxRs,
    AutocxxRsArchive,
    AutocxxRsFile,
    /// Work out the variables with a callback rather than using one of the
    /// fixed layouts above. It receives the path to the temporary directory and
    /// returns the variables to set, which are applied to the process that
    /// builds the code rather than to this one - so two tests using this at the
    /// same time cannot interfere with each other.
    Custom(RsFindEnvFn),
}

/// API to test building pre-generated files.
///
/// # Errors
///
/// Returns [`TestError::CppBuild`] or [`TestError::RsBuild`] when the C++ or
/// the Rust fails to build.
///
/// # Panics
///
/// Panics if the target directory cannot be created inside `folder`.
pub fn build_from_folder(
    folder: &Path,
    main_rs_file: &Path,
    generated_rs_files: Vec<PathBuf>,
    cpp_files: &[&str],
    rs_find_mode: RsFindMode,
) -> Result<(), TestError> {
    init_logging();
    if engine_only() {
        return Ok(());
    }
    let target_dir = folder.join("target");
    std::fs::create_dir(&target_dir).unwrap();
    let mut b = BuilderBuild::new();
    // This builder is made here rather than by the engine, so it is also this
    // function's job to ask for what the engine's would have added. The Rust
    // half below is sanitized by `fixture_rustflags` either way.
    add_sanitizer_flags(&mut b);
    for cpp_file in cpp_files {
        b.file(folder.join(cpp_file));
    }
    let b = configure_builder(&mut b)
        .out_dir(&target_dir)
        .include(folder)
        .include(folder.join("demo"));
    build_cpp(b, "autocxx-demo").map_err(TestError::CppBuild)?;
    acquire_lane()
        .build(
            &target_dir,
            "autocxx-demo",
            &folder,
            &["input.h", "cxx.h"],
            main_rs_file,
            generated_rs_files,
            rs_find_mode,
        )
        .map_err(TestError::RsBuild)?;
    Ok(())
}

/// How many fixture builds may be under way at once.
///
/// Not the thread count, because a lane is not free: it is a cargo build
/// directory of its own, holding its own copy of the fixture dependencies. Two
/// lanes cannot share one, for two independent reasons - cargo takes an
/// exclusive lock on a build directory, so the second build would wait rather
/// than overlap, and each fixture build starts with `cargo clean --package`,
/// which in a shared directory would delete a build another lane was in the
/// middle of.
///
/// Four is a compromise between the two costs, capped at the number of threads
/// there are to use them, and [`LANES_VAR`] overrides it for anyone whose
/// machine has a different one.
const DEFAULT_LANES: usize = 4;

/// Overrides [`DEFAULT_LANES`]. `1` restores the single serialized builder this
/// harness had before lanes existed, which is the first thing to try if a
/// fixture build ever looks like it is interfering with another.
const LANES_VAR: &str = "AUTOCXX_FIXTURE_LANES";

/// The lanes not currently building something, and whoever is waiting for one.
struct LanePool {
    free: Mutex<Vec<LaneDirs>>,
    freed: Condvar,
}

/// Takes a lane, waiting for one if all of them are busy.
///
/// Poisoning is recovered rather than propagated, as it was when this was a
/// single mutex around the one builder. Nothing that panics leaves a lane in a
/// state the next build minds. This mutex guards a `Vec` which is only ever
/// pushed and popped, so it cannot be torn; the lane itself is put back by
/// [`Lane`]'s `Drop`, which runs while the panic unwinds. What a panic can
/// leave behind is in the lane's staging directory - staging deletes an entry
/// before writing its replacement, so one can go missing, or be half-copied
/// under `KEEP_TEMPDIRS` - and that is recoverable because every build re-stages
/// the entries it needs, by name, before using them. An entry can still go
/// stale when nothing produces that filename, but staging is equally silent
/// about that whether the preceding test panicked or passed, so the poison was
/// never what guarded against it. Propagating it only replaces one real failure
/// with a `PoisonError` from every test that follows.
fn acquire_lane() -> Lane {
    static POOL: OnceLock<LanePool> = OnceLock::new();
    let pool = POOL.get_or_init(|| LanePool {
        free: Mutex::new(LaneDirs::lanes()),
        freed: Condvar::new(),
    });
    let mut free = pool.free.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if let Some(builder) = free.pop() {
            return Lane {
                pool,
                builder: Some(builder),
            };
        }
        free = pool
            .freed
            .wait(free)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// One lane, held for the length of one fixture build.
///
/// Returned to the pool when dropped, so a test whose build panics gives its
/// lane back rather than retiring it.
struct Lane {
    pool: &'static LanePool,
    /// Taken out only by `Drop`, which is the one place it may be `None`.
    builder: Option<LaneDirs>,
}

impl std::ops::Deref for Lane {
    type Target = LaneDirs;
    fn deref(&self) -> &LaneDirs {
        self.builder
            .as_ref()
            .expect("a lane leaves its guard only as the guard is dropped")
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        if let Some(builder) = self.builder.take() {
            self.pool
                .free
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(builder);
            self.pool.freed.notify_one();
        }
    }
}

/// The directory holding every lane's build directory.
///
/// Under `tests`, so that emptying it - which is what anyone short of disk
/// space does - empties these too.
fn lanes_root() -> PathBuf {
    workspace_dirs()
        .target_dir
        .join("tests")
        .join("fixture-lanes")
}

/// Holds the directory a fixture's library, headers and generated bindings are
/// staged into.
///
/// Staging writes fixed filenames - `libautocxx-demo` and the rest - so only one
/// build at a time can be using a given directory: whoever is building has to be
/// the one whose files are in it.
///
/// It used to be here for a second reason, that every fixture should build with
/// the same rustc flags, since a change in those rebuilds all of a fixture's
/// dependencies. That is now true by construction - see [`fixture_rustflags`],
/// which no longer names this directory or any other.
struct LaneDirs {
    /// Directory in which we'll keep any linkable libraries
    temp_dir: TempDir,
    /// The cargo build directory this lane's fixtures are built in, which is
    /// this lane's alone. See [`DEFAULT_LANES`].
    build_dir: PathBuf,
}

impl LaneDirs {
    /// The lanes, built once for the process.
    ///
    /// The directories are named by number, not after the process, so that a
    /// second test binary reuses what the first one built - which is the point,
    /// since what is in them is the fixture dependencies.
    ///
    /// Two suite processes at once against one target directory share these
    /// lanes and are not supported. Within one `cargo test` invocation they
    /// cannot overlap: cargo runs test binaries one after another.
    fn lanes() -> Vec<Self> {
        let count = match std::env::var(LANES_VAR) {
            Ok(count) => count
                .parse()
                .unwrap_or_else(|err| panic!("{LANES_VAR} is not a number of lanes: {err}")),
            Err(_) => DEFAULT_LANES
                .min(std::thread::available_parallelism().map_or(1, std::num::NonZero::get)),
        };
        assert!(count > 0, "{LANES_VAR} has to leave at least one lane");
        let lanes = lanes_root();
        (0..count)
            .map(|lane| {
                let build_dir = lanes.join(lane.to_string());
                std::fs::create_dir_all(&build_dir).unwrap();
                Self {
                    temp_dir: tempdir().unwrap(),
                    build_dir,
                }
            })
            .collect()
    }

    fn move_items_into_temp_dir<P1: AsRef<Path>>(&self, src_path: &P1, pattern: &str) {
        for item in std::fs::read_dir(src_path).unwrap() {
            let item = item.unwrap();
            if item.file_name().into_string().unwrap().contains(pattern) {
                let dest = self.temp_dir.path().join(item.file_name());
                if dest.exists() {
                    std::fs::remove_file(&dest).unwrap();
                }
                if KEEP_TEMPDIRS {
                    std::fs::copy(item.path(), dest).unwrap();
                } else {
                    std::fs::rename(item.path(), dest).unwrap();
                }
            }
        }
    }

    /// Builds `rs_path` and runs it. The `Err` is the report: rustc's
    /// diagnostics, or what the fixture printed when it failed.
    #[allow(clippy::too_many_arguments)]
    fn build<P1: AsRef<Path>, P2: AsRef<Path>>(
        &self,
        library_path: &P1,
        library_name: &str,
        header_path: &P2,
        header_names: &[&str],
        rs_path: &Path,
        generated_rs_files: Vec<PathBuf>,
        rs_find_mode: RsFindMode,
    ) -> Result<(), String> {
        // Copy all items from the source dir into our temporary dir if their name matches
        // the pattern given in `library_name`.
        self.move_items_into_temp_dir(library_path, library_name);
        for header_name in header_names {
            self.move_items_into_temp_dir(header_path, header_name);
        }
        for generated_rs in generated_rs_files {
            self.move_items_into_temp_dir(
                &generated_rs.parent().unwrap(),
                generated_rs.file_name().unwrap().to_str().unwrap(),
            );
        }
        let rustflags = fixture_rustflags(asan_requested(), tsan_requested());
        let rs_find_env = rs_find_env(rs_find_mode, self.temp_dir.path());
        fixture::FixtureBuild {
            rs_path,
            rustflags: &rustflags,
            link_search: self.temp_dir.path(),
            lane_dir: &self.build_dir,
            rs_find_env: &rs_find_env,
        }
        .build_and_run()
    }
}

/// Where cargo puts this workspace's build output, and the workspace's root.
///
/// Asked of cargo, because `CARGO_TARGET_DIR` and the workspace root are not
/// the whole answer - `build.target-dir` in a cargo config is a third. Asked
/// from the fixture package's directory, not this process's, because the
/// mdbook preprocessor runs wherever the book is being built.
struct WorkspaceDirs {
    target_dir: PathBuf,
    root: PathBuf,
}

fn workspace_dirs() -> &'static WorkspaceDirs {
    static DIRS: OnceLock<WorkspaceDirs> = OnceLock::new();
    DIRS.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
        let output = std::process::Command::new(&cargo)
            .args(["metadata", "--no-deps", "--format-version=1"])
            .current_dir(FIXTURE_PACKAGE_DIR)
            .output()
            .unwrap_or_else(|err| {
                panic!(
                    "the fixtures need a build directory of their own, and {cargo:?} could \
                     not be run in {FIXTURE_PACKAGE_DIR} to find out where it goes: {err}"
                )
            });
        assert!(
            output.status.success(),
            "the fixtures need a build directory of their own, and `cargo metadata` in \
             {FIXTURE_PACKAGE_DIR} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("`cargo metadata` was not readable JSON: {err}"));
        let dir = |key: &str| match metadata[key].as_str() {
            Some(dir) => PathBuf::from(dir),
            None => panic!("`cargo metadata` named no {key}"),
        };
        WorkspaceDirs {
            target_dir: dir("target_directory"),
            root: dir("workspace_root"),
        }
    })
}

/// The rustc flags a fixture builds with, one command-line argument per
/// element.
///
/// These REPLACE whatever RUSTFLAGS the run was started with, so a choice made
/// there has to be restated here or the fixture falls back to the profile
/// default - for debug info, the dev profile's 2. `=1` is what CI asks of
/// workspace builds, for reasons that hold here too: the file and line in a
/// panic backtrace, which is how a fixture that builds and then fails at
/// runtime says what went wrong, and a PDB on windows-msvc, without which those
/// backtraces are bare addresses. The sanitizer jobs pick `=0` for their own
/// workspace builds; their fixtures get `=1` like everyone else's, which only
/// lets a sanitizer report name a line.
///
/// Every element here is the same for every fixture in every process, which is
/// the property that matters: cargo fingerprints these flags, so anything that
/// varied would rebuild each fixture's dependencies before compiling it. The
/// staging directory used to be here, as a `-L`, and it varies - see
/// [`FIXTURE_LINK_SEARCH_VAR`] for where it went instead.
///
/// `-A dead_code`: a fixture binds more than it calls. No `-Dwarnings`:
/// fixtures are not warning-clean and are not meant to be; the one fixture
/// held to that standard asks with a crate-level attribute, which leaves these
/// flags - and so every fixture's dependencies - alone. See
/// `test_generated_code_is_warning_free`.
fn fixture_rustflags(asan: bool, tsan: bool) -> Vec<OsString> {
    let mut flags = vec![OsString::from("-Cdebuginfo=1")];
    for (requested, sanitizer) in [(asan, "sanitizer=address"), (tsan, "sanitizer=thread")] {
        if requested {
            flags.extend(["-Z", sanitizer].map(OsString::from));
        }
    }
    if asan || tsan {
        flags.extend(["-Clinker=clang++", "-Clink-arg=-fuse-ld=lld"].map(OsString::from));
    }
    flags.extend(["-A", "dead_code"].map(OsString::from));
    flags
}

/// Joins flags with the `0x1f` separator `CARGO_ENCODED_RUSTFLAGS` uses.
///
/// Not `RUSTFLAGS`, which cargo splits on whitespace with no quoting, so an
/// argument containing a space would not survive it. Cargo takes extra flags
/// from exactly one of `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`,
/// `target.*.rustflags` and `build.rustflags`, never merging them, so
/// `RUSTFLAGS` is cleared from the build to leave one answer.
fn encoded_rustflags(flags: &[OsString]) -> OsString {
    let mut encoded = OsString::new();
    for (i, flag) in flags.iter().enumerate() {
        if i > 0 {
            encoded.push("\u{1f}");
        }
        encoded.push(flag);
    }
    // Cargo reads this one as a `String` and ignores it otherwise, falling
    // through to sources this deliberately replaced - so a flag that is not
    // Unicode would lose every flag here and fail somewhere much further along.
    // Said here instead. Nothing composed today can be anything but ASCII; this
    // is what says so if that stops being true.
    assert!(
        encoded.to_str().is_some(),
        "the fixture's rustc flags are not valid Unicode, which \
         CARGO_ENCODED_RUSTFLAGS has to be: {encoded:?}"
    );
    encoded
}

/// Every variable that can tell generated code where to find its bindings.
/// Whichever of these a build does not want is removed rather than left alone,
/// so a value meant for a different test cannot change what gets built.
const RS_FIND_KEYS: [&str; 3] = ["AUTOCXX_RS", "AUTOCXX_RS_JSON_ARCHIVE", "AUTOCXX_RS_FILE"];

/// The environment variables that tell the generated code where to find the
/// Rust bindings, resolved for a given [`RsFindMode`].
fn rs_find_env(rs_find_mode: RsFindMode, temp_dir: &Path) -> RsFindEnv {
    let one = |key: &str, value: OsString| vec![(key.to_owned(), value)];
    match rs_find_mode {
        RsFindMode::AutocxxRs => one("AUTOCXX_RS", temp_dir.into()),
        RsFindMode::AutocxxRsArchive => one(
            "AUTOCXX_RS_JSON_ARCHIVE",
            temp_dir.join("gen.rs.json").into(),
        ),
        RsFindMode::AutocxxRsFile => {
            one("AUTOCXX_RS_FILE", temp_dir.join("gen0.include.rs").into())
        }
        RsFindMode::Custom(f) => f(temp_dir),
    }
}

/// The package whose `[dependencies]` become every fixture's.
///
/// Taken from this crate's manifest directory at compile time: the runtime
/// value belongs to whoever is running. See `fixture.rs`.
const FIXTURE_PACKAGE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixture-deps");

/// Tells the fixture where the library staged for it is.
///
/// Read by `autocxx-fixture-deps`'s build script, which turns it into a
/// `rustc-link-search`; the name is declared in both places and nowhere else.
///
/// It goes this way round rather than as a `-L` in [`fixture_rustflags`]
/// because cargo fingerprints rustc flags and does not fingerprint one crate's
/// link search path into another's. The staging directory is a fresh temporary
/// one per process, so as a flag it made every fixture's dependencies stale in
/// every new process - and every fixture build began by rebuilding them.
/// Emitted from a build script it invalidates that one build script and nothing
/// else, so the flags are now identical for every fixture everywhere and the
/// dependencies are compiled once.
const FIXTURE_LINK_SEARCH_VAR: &str = "AUTOCXX_FIXTURE_LINK_SEARCH";

/// Build failures can run to thousands of lines once every warning in the
/// generated code is included. Keep the tail, which is where the errors and any
/// summary are.
const MAX_DIAGNOSTIC_LINES: usize = 200;

/// The last [`MAX_DIAGNOSTIC_LINES`] of `lines`, without the blank lines at
/// either end, and saying how many were dropped off the front. `None` if there
/// was nothing but blank lines to begin with.
fn keep_last_lines(lines: &[&str]) -> Option<String> {
    let first = lines.iter().position(|line| !line.trim().is_empty())?;
    let last = lines.iter().rposition(|line| !line.trim().is_empty())?;
    let lines = &lines[first..=last];
    Some(match lines.len().checked_sub(MAX_DIAGNOSTIC_LINES) {
        None | Some(0) => lines.join("\n"),
        Some(omitted) => format!(
            "[...{omitted} earlier lines omitted...]\n{}",
            lines[omitted..].join("\n")
        ),
    })
}

/// Builds the C++ side, and on failure returns what the compiler said.
///
/// `cc` does not hand its caller the compiler's diagnostics. It pipes the
/// compiler's stderr and reprints it as `cargo:warning=` lines on this
/// process's *stdout* - where, under `cargo test`, libtest's capture swallows
/// them and attributes them to no test in particular - while the [`cc::Error`]
/// it returns says only "command did not execute successfully" and repeats the
/// command line. A C++ build failure therefore used to arrive with no
/// indication of what the compiler had objected to: the same hole the Rust side
/// had before this harness started capturing rustc's output, and the reason
/// a test could assert that the C++ build failed but never assert *why*.
///
/// So, on failure, compile each source again here, with as close a command as
/// `cc` will describe to us, and keep what it prints. Only a failing build pays
/// for this. What comes back is evidence about the sources, not proof about the
/// build that failed: see [`cpp_compiler_diagnostics`] for what the second pass
/// can and cannot stand for.
fn build_cpp(b: &cc::Build, output: &str) -> Result<(), String> {
    match b.try_compile(output) {
        Ok(()) => Ok(()),
        Err(err) => Err(format!("{err}\n{}", cpp_compiler_diagnostics(b))),
    }
}

/// Compiles each of `b`'s sources on its own and returns what the compiler said
/// about the ones that failed - or, when none of them did, an explanation of
/// why there is nothing to show.
///
/// The command is rebuilt from [`cc::Build::try_get_compiler`], which is `cc`'s
/// own account of the tool and its flags (the target and optimisation flags,
/// the include directories, everything this harness configured), plus the `-c`
/// and output-file arguments `cc` adds per source.
///
/// That is a reconstruction, not the invocation `cc` made. It is close enough
/// to be useful, and on `cc` 1.2.15 nothing observed here diverges - the
/// working directory and environment are this process's either way, the
/// arguments come out in the same order, and no response file is involved - but
/// none of that is promised by `cc`'s API and a later version could change it.
/// So a diagnostic reported here is what the compiler says about that source
/// now; it is not proof of what happened during the build that failed.
fn cpp_compiler_diagnostics(b: &cc::Build) -> String {
    let tool = match b.try_get_compiler() {
        Ok(tool) => tool,
        Err(err) => return format!("The compiler could not be identified to re-run it: {err}"),
    };
    let obj_dir = match tempdir() {
        Ok(obj_dir) => obj_dir,
        Err(err) => return format!("There was no temporary directory to compile into: {err}"),
    };
    let mut report = Vec::new();
    for (index, file) in b.get_files().enumerate() {
        let mut cmd = tool.to_command();
        // `-Fo` on MSVC-like compilers, `-o` everywhere else, following what
        // cc's own `command_add_output_file` does for the C++ sources this
        // harness builds.
        let obj = obj_dir.path().join(format!("diagnostics{index}.o"));
        if tool.is_like_msvc() {
            let mut arg = OsString::from("-Fo");
            arg.push(&obj);
            cmd.arg(arg);
        } else {
            cmd.arg("-o").arg(&obj);
        }
        cmd.arg("-c").arg(file);
        let output = match cmd.output() {
            Ok(output) => output,
            Err(err) => {
                report.push(format!(
                    "{} could not be recompiled to find out why: {err}",
                    file.display()
                ));
                continue;
            }
        };
        if output.status.success() {
            continue;
        }
        // Both streams: gcc and clang put diagnostics on stderr, cl.exe puts
        // them on stdout.
        report.push(format!(
            "--- compiling {} said: ---\n{}{}",
            file.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let report = report.join("\n");
    keep_last_lines(&report.lines().collect::<Vec<_>>()).unwrap_or_else(|| {
        "All sources compiled individually on re-run, so there are no diagnostics to \
         show. The original failure may have been transient, may have come from a \
         difference between that command and this one, or may have happened while \
         archiving or linking the objects rather than while compiling any of them."
            .to_string()
    })
}

fn write_to_file(tdir: &TempDir, filename: &str, content: &str) -> PathBuf {
    let path = tdir.path().join(filename);
    let mut f = File::create(&path).unwrap();
    f.write_all(content.as_bytes()).unwrap();
    path
}

/// A positive test, we expect to pass.
///
/// # Panics
///
/// Panics if the test fails.
#[track_caller]
pub fn run_test(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    generate: &[&str],
    generate_pods: &[&str],
) {
    do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives_from_lists(generate, generate_pods, None),
        None,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .unwrap();
}

// A trait for objects which can check the output of the code creation
// process.
pub trait CodeCheckerFns {
    /// Checks the generated Rust.
    ///
    /// # Errors
    ///
    /// Returns a [`TestError`] saying what the check found wrong.
    fn check_rust(&self, _rs: syn::File) -> Result<(), TestError> {
        Ok(())
    }
    /// Checks the generated C++ files.
    ///
    /// # Errors
    ///
    /// Returns a [`TestError`] saying what the check found wrong.
    fn check_cpp(&self, _cpp: &[PathBuf]) -> Result<(), TestError> {
        Ok(())
    }
    fn skip_build(&self) -> bool {
        false
    }
}

// A function applied to the resultant generated Rust code
// which can be used to inspect that code.
pub type CodeChecker = Box<dyn CodeCheckerFns>;

// A trait for objects which can modify builders for testing purposes.
pub trait BuilderModifierFns {
    fn modify_autocxx_builder<'a>(
        &self,
        builder: Builder<'a, TestBuilderContext>,
    ) -> Builder<'a, TestBuilderContext>;
    fn modify_cc_builder<'a>(&self, builder: &'a mut cc::Build) -> &'a mut cc::Build {
        builder
    }
}

pub type BuilderModifier = Box<dyn BuilderModifierFns>;

/// A positive test, we expect to pass.
///
/// # Panics
///
/// Panics if the test fails.
#[allow(clippy::too_many_arguments)] // least typing for each test
pub fn run_test_ex(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    builder_modifier: Option<BuilderModifier>,
    code_checker: Option<CodeChecker>,
    extra_rust: Option<TokenStream>,
) {
    do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives,
        builder_modifier,
        code_checker,
        extra_rust,
        "unsafe_ffi",
        None,
    )
    .unwrap();
}

pub fn run_generate_all_test(header_code: &str) {
    run_test_ex(
        "",
        header_code,
        quote! {},
        quote! { generate_all!() },
        None,
        None,
        None,
    );
}

pub fn run_test_expect_fail(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    generate: &[&str],
    generate_pods: &[&str],
) {
    do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives_from_lists(generate, generate_pods, None),
        None,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("Unexpected success");
}

/// As [`run_test_expect_fail`], but also insists on *why* it failed, so that a
/// test can pin the diagnostic a user will actually see rather than settling
/// for any failure at all.
pub fn run_test_expect_fail_with_error(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    generate: &[&str],
    generate_pods: &[&str],
    expected: &str,
) {
    run_test_expect_fail_with_errors(
        cxx_code,
        header_code,
        rust_code,
        generate,
        generate_pods,
        &[expected],
    );
}

/// As [`run_test_expect_fail_with_error`], but insists on several things at
/// once.
///
/// This is for a diagnostic which no single substring pins down - a C++
/// compiler's, say, where each compiler words the complaint differently and
/// only the type and verb they have in common can be relied upon.
pub fn run_test_expect_fail_with_errors(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    generate: &[&str],
    generate_pods: &[&str],
    expected: &[&str],
) {
    let Some(err) = do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives_from_lists(generate, generate_pods, None),
        None,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("Unexpected success") else {
        return;
    };
    assert_error_mentions(&err, expected);
}

/// As [`run_test_expect_fail_with_errors`], but takes the directives verbatim,
/// for a test which needs one the `generate` lists can't express.
pub fn run_test_expect_fail_with_error_ex(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    expected: &str,
) {
    run_test_expect_fail_with_errors_ex(
        cxx_code,
        header_code,
        rust_code,
        directives,
        None,
        &[expected],
    );
}

/// As [`run_test_expect_fail_with_error_ex`], but insisting on several things
/// at once, and taking `extra_rust` for a test whose Rust needs items outside
/// `main` - a `#[subclass]` struct and its trait impls, say.
///
/// The failure a test pins this way need not be a build failure: the harness
/// builds the generated Rust and runs it, so a test whose
/// C++ is *meant* to kill the process at runtime lands here too, and the
/// fixture's own output is part of what `expected` is matched against. See
/// `test_throwing_copy_constructor_terminates_the_process`.
pub fn run_test_expect_fail_with_errors_ex(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    extra_rust: Option<TokenStream>,
    expected: &[&str],
) {
    let Some(err) = do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives,
        None,
        None,
        extra_rust,
        "unsafe_ffi",
        None,
    )
    .expect_failure("Unexpected success") else {
        return;
    };
    assert_error_mentions(&err, expected);
}

/// As [`run_test_expect_fail_with_error_ex`], but for a test which also needs
/// a builder modifier - a C++ standard, say, without which the header would
/// fail for a different reason than the one being pinned.
pub fn run_test_expect_fail_with_error_modified(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    builder_modifier: Option<BuilderModifier>,
    expected: &str,
) {
    let Some(err) = do_run_test(
        cxx_code,
        header_code,
        rust_code,
        directives,
        builder_modifier,
        None,
        None,
        "unsafe_ffi",
        None,
    )
    .expect_failure("Unexpected success") else {
        return;
    };
    assert_error_mentions(&err, &[expected]);
}

fn assert_error_mentions(err: &TestError, expected: &[&str]) {
    // Both renderings, because a test may want to pin either: the `Debug` form
    // names the error variants, which is what a test about *classification*
    // cares about, while the `Display` form is the prose a user actually reads,
    // which is what a test about the *wording* has to look at. `Debug` alone
    // shows only variant names, so the wording would be untestable.
    let reported = match err {
        TestError::AutoCxx(err) => format!("{err:?}\n{err}"),
        err => format!("{err:?}"),
    };
    for expected in expected {
        assert!(
            reported.contains(expected),
            "expected the failure to mention {expected:?}, but it was: {reported}"
        );
    }
}

/// In the future maybe the tests will distinguish the exact type of failure expected.
pub enum TestError {
    AutoCxx(BuilderError),
    /// The C++ code failed to build. Carries `cc`'s own error, and after it the
    /// C++ compiler's diagnostics as `build_cpp` recovered them, truncated to
    /// the last `MAX_DIAGNOSTIC_LINES` lines.
    CppBuild(String),
    /// The generated Rust code failed to build, or built and then failed when
    /// run. Carries rustc's diagnostics or the fixture's output, truncated to
    /// the last `MAX_DIAGNOSTIC_LINES` lines.
    RsBuild(String),
    NoRs,
    RsFileOpen(std::io::Error),
    RsFileRead(std::io::Error),
    RsFileParse(syn::Error),
    RsCodeExaminationFail(String),
    CppCodeExaminationFail,
    /// `AUTOCXX_TEST_FINGERPRINTS` is set and cannot be honoured, or its store
    /// cannot be used. See `fingerprint.rs`.
    Fingerprint(String),
}

/// Hand-written rather than derived so that the build errors' diagnostics come
/// out verbatim. The derived `Debug` would escape every newline, turning the
/// compilers' output into one unreadable line in the panic message from
/// `.unwrap()` - which is precisely where a human needs to read it.
impl std::fmt::Debug for TestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AutoCxx(err) => write!(f, "AutoCxx({err:?})"),
            Self::CppBuild(diagnostics) => {
                write!(f, "CppBuild: the C++ failed to build:\n{diagnostics}")
            }
            Self::RsBuild(diagnostics) => {
                write!(
                    f,
                    "RsBuild: the generated Rust failed to build:\n{diagnostics}"
                )
            }
            Self::NoRs => write!(f, "NoRs"),
            Self::RsFileOpen(err) => write!(f, "RsFileOpen({err:?})"),
            Self::RsFileRead(err) => write!(f, "RsFileRead({err:?})"),
            Self::RsFileParse(err) => write!(f, "RsFileParse({err:?})"),
            Self::RsCodeExaminationFail(msg) => write!(f, "RsCodeExaminationFail({msg:?})"),
            Self::CppCodeExaminationFail => write!(f, "CppCodeExaminationFail"),
            Self::Fingerprint(problem) => write!(f, "Fingerprint: {problem}"),
        }
    }
}

#[must_use]
pub fn directives_from_lists(
    generate: &[&str],
    generate_pods: &[&str],
    extra_directives: Option<TokenStream>,
) -> TokenStream {
    let generate = generate.iter().map(|s| {
        quote! {
            generate!(#s)
        }
    });
    let generate_pods = generate_pods.iter().map(|s| {
        quote! {
            generate_pod!(#s)
        }
    });
    quote! {
        #(#generate)*
        #(#generate_pods)*
        #extra_directives
    }
}

/// Generates bindings for `header_code`, builds them with `cxx_code` and runs
/// `rust_code` against them.
///
/// # Errors
///
/// Returns a [`TestError`] naming the step which failed: generating the
/// bindings, building the C++ or the Rust, or a check of the generated code.
#[allow(clippy::too_many_arguments)] // least typing for each test
pub fn do_run_test(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    builder_modifier: Option<BuilderModifier>,
    rust_code_checker: Option<CodeChecker>,
    extra_rust: Option<TokenStream>,
    safety_policy: &str,
    module_attributes: Option<TokenStream>,
) -> Result<(), TestError> {
    let hexathorpe = Token![#](Span::call_site());
    let safety_policy = format_ident!("{}", safety_policy);
    let unexpanded_rust = quote! {
            #module_attributes

            use autocxx::prelude::*;

            include_cpp!(
                #hexathorpe include "input.h"
                safety!(#safety_policy)
                #directives
            );

            #extra_rust

            fn main() {
                #rust_code
            }

    };
    do_run_test_manual(
        cxx_code,
        header_code,
        unexpanded_rust,
        builder_modifier,
        rust_code_checker,
    )
}

/// Begins a fixture's C++ snippet to have its translation unit include the
/// generated headers before the fixture's header rather than after it.
pub const GENERATED_HEADERS_FIRST: &str = "// autocxx-test: generated headers first\n";

/// The [`BuilderContext`] used in autocxx's integration tests.
pub struct TestBuilderContext;

impl BuilderContext for TestBuilderContext {
    fn get_dependency_recorder() -> Option<Box<dyn RebuildDependencyRecorder>> {
        None
    }
}

/// As [`do_run_test`], with `rust_code` holding the whole `include_cpp!`
/// block.
///
/// With `AUTOCXX_TEST_FINGERPRINTS` set, the build is skipped when a fixture
/// with the same fingerprint passed before - see `fingerprint.rs`.
///
/// # Errors
///
/// Returns a [`TestError`] naming the step which failed: generating the
/// bindings, building the C++ or the Rust, or a check of the generated code;
/// or [`TestError::Fingerprint`] when `AUTOCXX_TEST_FINGERPRINTS` is set and
/// cannot be honoured.
///
/// # Panics
///
/// Panics if the temporary directory or the files in it cannot be created.
pub fn do_run_test_manual(
    cxx_code: &str,
    header_code: &str,
    mut rust_code: TokenStream,
    builder_modifier: Option<BuilderModifier>,
    rust_code_checker: Option<CodeChecker>,
) -> Result<(), TestError> {
    const HEADER_NAME: &str = "input.h";

    init_logging();
    let builder_modifier = consider_forcing_wrapper_generation(builder_modifier);

    // Step 2: Write the C++ header snippet to a temp file
    let tdir = tempdir().unwrap();
    write_to_file(&tdir, HEADER_NAME, &format!("#pragma once\n{header_code}"));
    write_to_file(&tdir, "cxx.h", HEADER);

    rust_code.append_all(quote! {
        #[link(name="autocxx-demo")]
        extern "C" {}
    });
    info!("Unexpanded Rust: {rust_code}");

    let write_rust_to_file = |ts: &TokenStream| -> PathBuf {
        // Step 3: Write the Rust code to a temp file
        let rs_code = format!("{ts}");
        write_to_file(&tdir, "input.rs", &rs_code)
    };

    let target_dir = tdir.path().join("target");
    std::fs::create_dir(&target_dir).unwrap();

    let rs_path = write_rust_to_file(&rust_code);

    info!("Path is {:?}", tdir.path());
    let builder = Builder::<TestBuilderContext>::new(&rs_path, [tdir.path()])
        .custom_gendir(target_dir.clone());
    let builder = if let Some(builder_modifier) = &builder_modifier {
        builder_modifier.modify_autocxx_builder(builder)
    } else {
        builder
    };
    let build_results = builder.build_listing_files().map_err(TestError::AutoCxx)?;
    if engine_only() {
        return Ok(());
    }
    let mut b = build_results.0;
    let generated_rs_files = build_results.1;

    if let Some(code_checker) = &rust_code_checker {
        let mut file = File::open(generated_rs_files.first().ok_or(TestError::NoRs)?)
            .map_err(TestError::RsFileOpen)?;
        let mut content = String::new();
        file.read_to_string(&mut content)
            .map_err(TestError::RsFileRead)?;

        let ast = syn::parse_file(&content).map_err(TestError::RsFileParse)?;
        code_checker.check_rust(ast)?;
        code_checker.check_cpp(&build_results.2)?;
        if code_checker.skip_build() {
            return Ok(());
        }
    }

    if !cxx_code.is_empty() {
        // Step 4: Write the C++ code snippet to a .cc file, along with a #include
        //         of the header emitted in step 5.
        let cxx_code = match cxx_code.strip_prefix(GENERATED_HEADERS_FIRST) {
            Some(cxx_code) => format!("#include \"cxxgen.h\"\n#include \"input.h\"\n{cxx_code}"),
            None => format!("#include \"input.h\"\n#include \"cxxgen.h\"\n{cxx_code}"),
        };
        let cxx_path = write_to_file(&tdir, "input.cxx", &cxx_code);
        b.file(cxx_path);
    }

    let b = configure_builder(&mut b).out_dir(&target_dir);
    let b = if let Some(builder_modifier) = builder_modifier {
        builder_modifier.modify_cc_builder(b)
    } else {
        b
    };
    let b = b.include(tdir.path());
    let pending = match fingerprint::lookup(&fingerprint::FixtureInputs {
        test_dir: tdir.path(),
        cc: b,
        rustflags: &fixture_rustflags(asan_requested(), tsan_requested()),
        wrappers_forced: wrappers_forced(),
    })
    .map_err(TestError::Fingerprint)?
    {
        fingerprint::Lookup::Passed => return Ok(()),
        fingerprint::Lookup::Off => None,
        fingerprint::Lookup::Unknown(pending) => Some(pending),
    };
    let result = build_and_run_fixture(b, tdir, &rs_path, generated_rs_files);
    let recorded = pending.map(|pending| pending.finish(result.is_ok()));
    result?;
    recorded.transpose().map_err(TestError::Fingerprint)?;
    Ok(())
}

/// Builds the C++ in `b` and the Rust at `rs_path`, and runs the result.
fn build_and_run_fixture(
    b: &cc::Build,
    tdir: TempDir,
    rs_path: &Path,
    generated_rs_files: Vec<PathBuf>,
) -> Result<(), TestError> {
    let target_dir = tdir.path().join("target");
    build_cpp(b, "autocxx-demo").map_err(TestError::CppBuild)?;
    if KEEP_TEMPDIRS {
        println!("Generated .rs files: {generated_rs_files:?}");
    }
    // Step 8: build the Rust file and run it.
    let r = acquire_lane().build(
        &target_dir,
        "autocxx-demo",
        &tdir.path(),
        &["input.h", "cxx.h"],
        rs_path,
        generated_rs_files,
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tdir.keep().to_str());
    }
    r.map_err(TestError::RsBuild)?;
    Ok(())
}

/// What a fixture expecting a failure does with its result.
pub trait ExpectFailure {
    /// The error; `None`, with a line saying the expectation was not checked,
    /// where `AUTOCXX_TEST_ENGINE_ONLY` stopped the fixture after generation,
    /// before the build or run whose failure it expects.
    ///
    /// # Panics
    ///
    /// With `unexpected` where the fixture succeeded otherwise.
    fn expect_failure(self, unexpected: &str) -> Option<TestError>;
}

impl ExpectFailure for Result<(), TestError> {
    fn expect_failure(self, unexpected: &str) -> Option<TestError> {
        match self {
            Err(e) => Some(e),
            Ok(()) if engine_only() => {
                println!("not checked in engine-only mode: {unexpected}");
                None
            }
            Ok(()) => panic!("{unexpected}"),
        }
    }
}

/// Whether `AUTOCXX_TEST_ENGINE_ONLY` asks a fixture to stop once the engine
/// has generated its code: nothing is checked, compiled or run.
#[must_use]
pub fn engine_only() -> bool {
    std::env::var_os("AUTOCXX_TEST_ENGINE_ONLY").is_some()
}

/// Whether `AUTOCXX_ASAN` asks for sanitized fixtures.
fn asan_requested() -> bool {
    std::env::var_os("AUTOCXX_ASAN").is_some()
}

/// Whether `AUTOCXX_TSAN` asks for fixtures under the thread sanitizer.
fn tsan_requested() -> bool {
    std::env::var_os("AUTOCXX_TSAN").is_some()
}

/// Whether `AUTOCXX_FORCE_WRAPPER_GENERATION` is set.
fn wrappers_forced() -> bool {
    std::env::var("AUTOCXX_FORCE_WRAPPER_GENERATION").is_ok()
}

/// If `AUTOCXX_FORCE_WRAPPER_GENERATION` is set, always force both C++
/// and Rust side shims, for extra testing of obscure code paths.
fn consider_forcing_wrapper_generation(
    existing_builder_modifier: Option<BuilderModifier>,
) -> Option<BuilderModifier> {
    if wrappers_forced() {
        Some(Box::new(ForceWrapperGeneration(existing_builder_modifier)))
    } else {
        existing_builder_modifier
    }
}

struct ForceWrapperGeneration(Option<BuilderModifier>);

impl BuilderModifierFns for ForceWrapperGeneration {
    fn modify_autocxx_builder<'a>(
        &self,
        builder: Builder<'a, TestBuilderContext>,
    ) -> Builder<'a, TestBuilderContext> {
        let builder = builder.force_wrapper_generation(true);
        if let Some(modifier) = &self.0 {
            modifier.modify_autocxx_builder(builder)
        } else {
            builder
        }
    }
    fn modify_cc_builder<'a>(&self, builder: &'a mut cc::Build) -> &'a mut cc::Build {
        if let Some(modifier) = &self.0 {
            modifier.modify_cc_builder(builder)
        } else {
            builder
        }
    }
}

/// Tests for the rustc flags a fixture is built with.
#[cfg(test)]
mod tests {
    use super::{encoded_rustflags, fixture_rustflags, OsString};
    use std::path::MAIN_SEPARATOR;

    /// The arguments cargo will hand rustc: what the harness composed, put
    /// through the encoding and taken back out again. Compared as a list rather
    /// than as one joined string, because joining is exactly what loses the
    /// boundaries these tests are about - `["-A dead_code"]` and `["-A",
    /// "dead_code"]` join to the same thing and encode to different ones.
    fn decoded(flags: &[OsString]) -> Vec<String> {
        encoded_rustflags(flags)
            .to_str()
            .unwrap()
            .split('\u{1f}')
            .map(str::to_owned)
            .collect()
    }

    /// An argument containing a space survives the encoding as ONE argument.
    ///
    /// Nothing the harness composes today contains a space - see
    /// [`the_flags_name_no_path`] - so this pins the encoder rather than any
    /// present caller. It is here because the test it replaces covered this
    /// property incidentally, by putting a path with a space through it: through
    /// `$RUSTFLAGS`, which cargo splits on whitespace with no quoting of any
    /// kind, the tail of that path became a second input filename and every
    /// fixture failed to build. An encoder which started splitting its
    /// arguments again would pass every other test here, because they are all
    /// single words.
    #[test]
    fn an_argument_containing_a_space_stays_one_argument() {
        let args = decoded(&[
            OsString::from("-Clink-arg=--script=/tmp/space dir/link.x"),
            OsString::from("-Cdebuginfo=1"),
        ]);
        assert_eq!(
            args,
            ["-Clink-arg=--script=/tmp/space dir/link.x", "-Cdebuginfo=1"]
        );
        assert!(
            !args.iter().any(|arg| arg == "dir/link.x"),
            "the argument was split on its space: {args:?}"
        );
    }

    /// The flags carry no filesystem path, which is what keeps them the same
    /// for every fixture in every process - and so keeps cargo's fingerprints
    /// for a fixture's dependencies valid across processes and across runs.
    ///
    /// The staging directory now travels in
    /// [`super::FIXTURE_LINK_SEARCH_VAR`], one environment variable holding one
    /// value, which no layer splits. That channel's own end-to-end behaviour
    /// with a space in the path is not asserted here - see the note in the pull
    /// request which introduced it.
    #[test]
    fn the_flags_name_no_path() {
        for (asan, tsan) in [(false, false), (true, false), (false, true)] {
            let args = decoded(&fixture_rustflags(asan, tsan));
            assert!(
                !args.iter().any(|arg| arg == "-L"),
                "a search path is back in the fixture's flags: {args:?}"
            );
            assert!(
                !args.iter().any(|arg| arg.contains(MAIN_SEPARATOR)),
                "a path is back in the fixture's flags: {args:?}"
            );
        }
    }

    /// Exactly the arguments a fixture builds with.
    #[test]
    fn the_flags_are_the_ones_a_fixture_always_built_with() {
        assert_eq!(
            decoded(&fixture_rustflags(false, false)),
            ["-Cdebuginfo=1", "-A", "dead_code"]
        );
        assert_eq!(
            decoded(&fixture_rustflags(true, false)),
            [
                "-Cdebuginfo=1",
                "-Z",
                "sanitizer=address",
                "-Clinker=clang++",
                "-Clink-arg=-fuse-ld=lld",
                "-A",
                "dead_code"
            ]
        );
        assert_eq!(
            decoded(&fixture_rustflags(false, true)),
            [
                "-Cdebuginfo=1",
                "-Z",
                "sanitizer=thread",
                "-Clinker=clang++",
                "-Clink-arg=-fuse-ld=lld",
                "-A",
                "dead_code"
            ]
        );
    }
}
