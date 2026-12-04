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
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, PoisonError},
};

use autocxx_engine::{
    add_sanitizer_flags, Builder, BuilderBuild, BuilderContext, BuilderError,
    RebuildDependencyRecorder, HEADER,
};
use log::info;
use once_cell::sync::OnceCell;
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, TokenStreamExt};
use syn::Token;
use tempfile::{tempdir, TempDir};

mod fixture;

const KEEP_TEMPDIRS: bool = false;

/// What the suite logs when `RUST_LOG` says nothing - env_logger's
/// default-filter spec, in env_logger's own syntax, and overridden entirely by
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
/// member (kind FriendDecl)", almost all of it bindgen's running commentary on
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
/// Neither this nor [`doctest_with_std`] takes the directory of the package to
/// build against any more, and neither writes `CARGO_MANIFEST_DIR` or
/// `CARGO_PKG_NAME` into this process. Nothing read either: the package a
/// fixture is built against is the one named by this crate's
/// `FIXTURE_PACKAGE_DIR`, whoever is calling. Nor may they still write that
/// variable - the mdbook preprocessor calls these from several threads at once,
/// so a writer here would be racing the one in `build_in_process`, and a doctest
/// could be built against the wrong package's dependencies.
pub fn doctest(cxx_code: &str, header_code: &str, rust_code: TokenStream) -> Result<(), TestError> {
    doctest_with_std(cxx_code, header_code, rust_code, None)
}

/// As [`doctest`], for an example which needs a C++ standard other than the
/// C++14 the rest of the book is built at - `Some("c++17")` for one which
/// mentions `std::string_view`, say. Both halves of the build are told, since
/// nothing else makes them agree.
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
    static TRIPLE: OnceCell<String> = OnceCell::new();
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
/// name/value pairs. Applied to the process that builds the code, on top of a
/// cleared set of `RS_FIND_KEYS` (the `AUTOCXX_RS*` variables).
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
pub fn build_from_folder(
    folder: &Path,
    main_rs_file: &Path,
    generated_rs_files: Vec<PathBuf>,
    cpp_files: &[&str],
    rs_find_mode: RsFindMode,
) -> Result<(), TestError> {
    init_logging();
    let target_dir = folder.join("target");
    std::fs::create_dir(&target_dir).unwrap();
    let mut b = BuilderBuild::new();
    // This builder is made here rather than by the engine, so it is also this
    // function's job to ask for what the engine's would have added. The Rust
    // half below is sanitized by `fixture_rustflags` either way.
    add_sanitizer_flags(&mut b);
    for cpp_file in cpp_files.iter() {
        b.file(folder.join(cpp_file));
    }
    let b = configure_builder(&mut b)
        .out_dir(&target_dir)
        .include(folder)
        .include(folder.join("demo"));
    build_cpp(b, "autocxx-demo").map_err(TestError::CppBuild)?;
    // use the trybuild crate to build the Rust file.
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
/// than overlap, and trybuild runs `cargo clean --package` before each fixture,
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
    free: Mutex<Vec<LinkableTryBuilder>>,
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
    static POOL: OnceCell<LanePool> = OnceCell::new();
    let pool = POOL.get_or_init(|| LanePool {
        free: Mutex::new(LinkableTryBuilder::lanes()),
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
    builder: Option<LinkableTryBuilder>,
}

impl std::ops::Deref for Lane {
    type Target = LinkableTryBuilder;
    fn deref(&self) -> &LinkableTryBuilder {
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
struct LinkableTryBuilder {
    /// Directory in which we'll keep any linkable libraries
    temp_dir: TempDir,
    /// The cargo build directory this lane's fixtures are built in, which is
    /// this lane's alone. See [`DEFAULT_LANES`].
    build_dir: PathBuf,
}

impl LinkableTryBuilder {
    /// The lanes, built once for the process.
    ///
    /// The directories are named by number, not after the process, so that a
    /// second test binary reuses what the first one built - which is the point,
    /// since what is in them is the fixture dependencies.
    ///
    /// Two suite processes running at the same time against one target directory
    /// therefore share a lane's trybuild project, where each fixture starts with
    /// a `cargo clean --package`. Within one `cargo test` invocation that cannot
    /// happen: cargo runs test binaries one after another, so this suite, the
    /// `builder_e2e_test` binary and `autocxx-gen`'s `cmd_test` never overlap.
    /// Independent invocations - two `cargo test`s at once, or a suite alongside
    /// the mdbook preprocessor - are not covered by that, and fall back on
    /// trybuild's own lock on the project directory (`Lock::acquire` in its
    /// `run.rs`), held across the whole run. That lock is best-effort: a lock
    /// file with a heartbeat, broken by anyone who finds it 1.5 seconds stale,
    /// and skipped entirely where the filesystem will not support it
    /// (`flock.rs`). So two suites at once against one target directory is
    /// unsupported here rather than merely slow.
    fn lanes() -> Vec<LinkableTryBuilder> {
        let count = match std::env::var(LANES_VAR) {
            Ok(count) => count
                .parse()
                .unwrap_or_else(|err| panic!("{LANES_VAR} is not a number of lanes: {err}")),
            Err(_) => DEFAULT_LANES.min(
                std::thread::available_parallelism()
                    .map(|threads| threads.get())
                    .unwrap_or(1),
            ),
        };
        assert!(count > 0, "{LANES_VAR} has to leave at least one lane");
        // Beside the fixture project trybuild will create, so that emptying the
        // suite's `tests` directory - which is what anyone short of disk space
        // does - empties these too.
        let lanes = workspace_dirs()
            .target_dir
            .join("tests")
            .join("fixture-lanes");
        (0..count)
            .map(|lane| {
                let build_dir = lanes.join(lane.to_string());
                std::fs::create_dir_all(&build_dir).unwrap();
                LinkableTryBuilder {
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

    /// Builds `rs_path` using trybuild. On failure, the `Err` carries the report
    /// trybuild printed - i.e. rustc's diagnostics - because that is the only
    /// place they exist, and without them a build failure (particularly one that
    /// only reproduces on one platform's CI) is impossible to diagnose.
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
        let asan = std::env::var_os("AUTOCXX_ASAN").is_some();
        let rustflags = fixture_rustflags(asan);
        let rs_find_env = rs_find_env(rs_find_mode, self.temp_dir.path());
        if use_trybuild() {
            run_trybuild(
                rs_path,
                &rustflags,
                self.temp_dir.path(),
                &self.build_dir,
                &rs_find_env,
            )
        } else {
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
}

/// Selects the fixture builder: unset or `cargo` drives cargo directly,
/// `trybuild` goes through trybuild.
const BUILDER_VAR: &str = "AUTOCXX_FIXTURE_BUILDER";

fn use_trybuild() -> bool {
    static TRYBUILD: OnceCell<bool> = OnceCell::new();
    *TRYBUILD.get_or_init(|| match std::env::var(BUILDER_VAR).as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("cargo") => false,
        Ok("trybuild") => true,
        other => panic!("{BUILDER_VAR} must be `cargo` or `trybuild`, not {other:?}"),
    })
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
    static DIRS: OnceCell<WorkspaceDirs> = OnceCell::new();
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
/// there has to be restated here or the child falls back to the profile
/// default - for debug info, the dev profile's 2. `=1` is what CI asks of
/// workspace builds, for reasons that hold here too: the file and line in a
/// panic backtrace, which is how a fixture that builds and then fails at
/// runtime says what went wrong, and a PDB on windows-msvc, without which those
/// backtraces are bare addresses. The asan job picks `=0` for its own workspace
/// build; its fixtures get `=1` like everyone else's, which only lets a
/// sanitizer report name a line.
///
/// Every element here is the same for every fixture in every process, which is
/// the property that matters: cargo fingerprints these flags, so anything that
/// varied would rebuild each fixture's dependencies before compiling it. The
/// staging directory used to be here, as a `-L`, and it varies - see
/// [`FIXTURE_LINK_SEARCH_VAR`] for where it went instead.
///
/// `--cfg trybuild -A dead_code` is trybuild's own contribution, restated here
/// for the reason given in [`encoded_rustflags`].
///
/// No `-Dwarnings`: fixtures are not warning-clean and are not meant to be. The
/// one fixture which holds the code autocxx *generates* to that standard asks for
/// it with a crate-level attribute instead, which leaves these flags - and so
/// every fixture's dependencies - alone. See
/// `test_generated_code_is_warning_free`, which records what the `dead_code`
/// allow above does to it.
fn fixture_rustflags(asan: bool) -> Vec<OsString> {
    let mut flags = vec![OsString::from("-Cdebuginfo=1")];
    if asan {
        flags.extend(
            [
                "-Z",
                "sanitizer=address",
                "-Clinker=clang++",
                "-Clink-arg=-fuse-ld=lld",
            ]
            .map(OsString::from),
        );
    }
    flags.extend(["--cfg", "trybuild", "-A", "dead_code"].map(OsString::from));
    flags
}

/// Joins flags with the `0x1f` separator `CARGO_ENCODED_RUSTFLAGS` uses.
///
/// That variable rather than `RUSTFLAGS`, which cargo splits on whitespace with
/// no quoting or escaping of any kind. That used to be the whole reason: the
/// `-L` naming the staging directory could not be expressed there at all once
/// the path contained a space, and a Windows profile under `C:\Users\First
/// Last` or a `TMPDIR` with a space in it gave `error: multiple input filenames
/// provided`, every fixture, always. No path goes through here any more - see
/// [`FIXTURE_LINK_SEARCH_VAR`] - but the second reason below stands on its own,
/// and a channel with no splitting rule keeps the question from coming back.
///
/// Cargo takes extra flags from exactly one of four sources - the first of
/// `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, `target.*.rustflags`,
/// `build.rustflags` that is set - and never merges them. That is why
/// [`fixture_rustflags`] ends with `--cfg trybuild -A dead_code`: trybuild adds
/// those two itself, by reading `$RUSTFLAGS` and re-exporting it with them
/// appended (1.0.81 `src/rustflags.rs`) and by writing them into the fixture
/// crate's `build.rustflags`, and taking the encoded channel makes cargo ignore
/// both. Restating them keeps what rustc sees identical. The dependency is
/// pinned to `=1.0.81` - see `Cargo.toml` - so that list cannot change
/// underneath this.
///
/// `RUSTFLAGS` is cleared from the child rather than left for cargo to ignore,
/// so that only one answer to the question is present.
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

/// Name of the binary this harness runs to build generated Rust code. It is a
/// `[[bin]]` of this same crate, so cargo builds it into the profile directory
/// of whatever target directory is in use. See [`find_trybuild_child_bin`] for
/// how it is located from there.
const TRYBUILD_CHILD_BIN_NAME: &str = "autocxx-trybuild-child";

/// Carries the path of the Rust file to build. Its presence is what puts the
/// child binary into build mode.
const TRYBUILD_CHILD_RS_PATH: &str = "AUTOCXX_TRYBUILD_CHILD_RS_PATH";

/// The package whose `[dependencies]` become every fixture's.
///
/// trybuild builds a fixture as a crate of its own, and composes that crate's
/// manifest out of the dependencies of the package `CARGO_MANIFEST_DIR` names.
/// Unset, that is whichever package is running the test - this harness, or
/// `autocxx-gen`, or the mdbook preprocessor - so each fixture was built
/// against that package's entire dependency set. For this harness that meant
/// the engine and the bindgen vendored into it, `syn`, `cc`, `tempfile`,
/// `env_logger`; for `autocxx-gen`, `clap` and `miette`. No fixture names any
/// of them, and each caller paid for its own copy in its own trybuild project
/// directory.
///
/// `autocxx-fixture-deps` lists what a fixture does name, so pointing every
/// caller at it both shrinks that build and makes it one build rather than
/// three.
///
/// Taken from this crate's manifest directory at compile time. The runtime
/// value cannot be used: it belongs to whoever is running.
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

/// Printed by the child the moment it enters build mode, so that the parent can
/// tell "the build ran and succeeded" apart from "whatever ran under that name
/// was not the child, and did nothing at all". Without it a missing or wrong
/// child would look exactly like a passing test.
const TRYBUILD_CHILD_SENTINEL: &str = "@@ autocxx trybuild child running @@";

/// Body of the `autocxx-trybuild-child` binary: builds the Rust file named by
/// the `AUTOCXX_TRYBUILD_CHILD_RS_PATH` environment variable, and returns `true`
/// if it did. `false` means the variable was unset, so nobody asked for a build
/// and the caller has nothing to do.
///
/// It lives here, rather than in the binary, so that both ends of the protocol -
/// the variable, the sentinel, what an exit status means - are written down
/// once, next to the code that starts the child.
#[doc(hidden)]
pub fn run_trybuild_child_if_requested() -> bool {
    let rs_path = match std::env::var_os(TRYBUILD_CHILD_RS_PATH) {
        Some(rs_path) => PathBuf::from(rs_path),
        None => return false,
    };
    // Before anything is allowed to spawn a process. trybuild's cargo, and every
    // rustc and build script under it, inherit this environment, and nothing
    // underneath a build has any business being told to start one of its own.
    std::env::remove_var(TRYBUILD_CHILD_RS_PATH);
    println!("{TRYBUILD_CHILD_SENTINEL}");
    let test_cases = trybuild::TestCases::new();
    test_cases.pass(rs_path);
    // `TestCases` runs the build - and panics if it fails - when it drops. The
    // panic is deliberately not caught: it is what gives this process the
    // non-zero exit status that tells the parent the build failed.
    drop(test_cases);
    true
}

/// Builds `rs_path` with trybuild in a child process, and on failure returns the
/// child's output - i.e. rustc's diagnostics as trybuild rendered them.
///
/// The build has to happen in a separate process because of where trybuild's
/// report goes. trybuild prints it through its *own* `println!` macro
/// (`trybuild::term`), which writes to a `termcolor::StandardStream::stderr` and
/// therefore straight to file descriptor 2. libtest's per-test output capture is
/// a thread-local that only `std::io::_print`/`_eprint` - the *std* `print!` and
/// `eprint!` macros - consult, so trybuild's diagnostics bypass it entirely:
/// they land in the raw process stderr, unattributed to any test and nowhere
/// near the `failures:` block that names the test which produced them. On a
/// suite this size that makes a build failure effectively undiagnosable, which
/// is exactly the position a platform-specific CI failure leaves you in.
///
/// Giving the build its own process is what makes capturing it safe. Redirecting
/// this process's own fd 2 would be much less code, but fd 2 is process-global
/// and these tests run in parallel while spawning compiler children constantly,
/// so it would swallow output belonging to unrelated tests. A child's pipe
/// belongs to that child alone.
///
/// The child is the [`TRYBUILD_CHILD_BIN_NAME`] binary, whose entire job this
/// is. It used to be this same executable re-entered, which meant every test
/// binary had to expose a pseudo-test for the harness to filter on - and then
/// carry it in every listing of its tests, and in every ignored count, forever.
fn run_trybuild(
    rs_path: &Path,
    rustflags: &[OsString],
    link_search: &Path,
    build_dir: &Path,
    rs_find_env: &[(String, OsString)],
) -> Result<(), String> {
    let child_bin = match find_trybuild_child_bin() {
        Ok(child_bin) => child_bin,
        Err(reason) => {
            return build_in_process(
                rs_path,
                rustflags,
                link_search,
                build_dir,
                rs_find_env,
                &reason,
            )
        }
    };
    let mut cmd = std::process::Command::new(child_bin);
    cmd.env(TRYBUILD_CHILD_RS_PATH, rs_path)
        .env("CARGO_MANIFEST_DIR", FIXTURE_PACKAGE_DIR)
        .env(FIXTURE_LINK_SEARCH_VAR, link_search)
        // What makes this lane's builds independent of the others': trybuild
        // takes its project directory, and the build directory under it, from
        // what cargo reports here.
        .env("CARGO_TARGET_DIR", build_dir)
        .env("CARGO_ENCODED_RUSTFLAGS", encoded_rustflags(rustflags))
        .env_remove("RUSTFLAGS")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Clear the lot before setting what this build wants, so that a variable
    // inherited from our own environment cannot redirect the child.
    for key in RS_FIND_KEYS {
        cmd.env_remove(key);
    }
    for (key, value) in rs_find_env {
        cmd.env(key, value);
    }
    let output = match cmd.output() {
        Ok(output) => output,
        Err(err) => {
            return build_in_process(
                rs_path,
                rustflags,
                link_search,
                build_dir,
                rs_find_env,
                &format!("the `{TRYBUILD_CHILD_BIN_NAME}` helper could not be run ({err})"),
            )
        }
    };
    let mut report = String::from_utf8_lossy(&output.stdout).into_owned();
    report.push_str(&String::from_utf8_lossy(&output.stderr));
    if !report.contains(TRYBUILD_CHILD_SENTINEL) {
        // Whatever ran never announced itself as the child, so its exit status
        // says nothing about the build and must not be trusted.
        return build_in_process(
            rs_path,
            rustflags,
            link_search,
            build_dir,
            rs_find_env,
            &format!(
                "the executable found as `{TRYBUILD_CHILD_BIN_NAME}` did not announce \
                 itself as this harness's child process, so it is not the helper this \
                 harness expects"
            ),
        );
    }
    if output.status.success() {
        Ok(())
    } else {
        Err(summarize_rs_build_failure(&report))
    }
}

/// How far above the running executable to look for the helper. Cargo's classic
/// layout needs two levels - a test binary sits in `<profile>/deps` and the
/// helper in `<profile>` - but the per-unit layout cargo uses on nightly puts
/// that same test binary in `<profile>/build/<package>/<hash>/out`, five levels
/// down. Eight leaves room for the layout to change again without the search
/// wandering out of the target directory.
const TRYBUILD_CHILD_SEARCH_DEPTH: usize = 8;

/// Locates the [`TRYBUILD_CHILD_BIN_NAME`] binary.
///
/// Cargo hands a package's own test binaries the path to each of its binaries in
/// `CARGO_BIN_EXE_<name>`, and that is the answer whenever there is one: it is
/// cargo's own, so no layout of the target directory can invalidate it. Only the
/// test targets of the crate that *owns* the helper get it, though, and the
/// harness is also used from another package's tests and from the mdbook
/// preprocessor - so failing that, look for the file, from the running
/// executable's own directory upwards.
///
/// Nothing here reads a variable that this process might have set for itself.
/// The harness and its tests write to the environment (`OUT_DIR`,
/// `CARGO_ENCODED_RUSTFLAGS`, the `AUTOCXX_RS*` family) while other tests are
/// running, and a search that
/// consulted those would find whatever the last test happened to leave behind.
///
/// The `Err` is the reason to show whoever ends up reading a build failure
/// without diagnostics, so it says what would have to be built to get them.
fn find_trybuild_child_bin() -> Result<PathBuf, String> {
    let file_name = format!("{TRYBUILD_CHILD_BIN_NAME}{}", std::env::consts::EXE_SUFFIX);
    // Checked rather than trusted: an inherited value could name a binary from
    // some other build, and falling through to the search is better than running
    // whatever that is.
    let from_cargo = std::env::var_os(format!("CARGO_BIN_EXE_{TRYBUILD_CHILD_BIN_NAME}"))
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    if let Some(child_bin) = from_cargo {
        return Ok(child_bin);
    }
    let current_exe = std::env::current_exe()
        .map_err(|err| format!("this executable's own path could not be determined ({err})"))?;
    let dir = current_exe.parent().ok_or_else(|| {
        format!(
            "this executable's own path ({}) names no directory to look in",
            current_exe.display()
        )
    })?;
    find_bin_in_ancestors(dir, &file_name).ok_or_else(|| {
        format!(
            "cargo did not say where the `{TRYBUILD_CHILD_BIN_NAME}` helper is, and there is \
             no `{file_name}` in {} or the {} directories above it. It is a binary of the \
             `autocxx-integration-tests` package, which cargo builds only when asked to build \
             that package - so a run confined to some other package, such as \
             `cargo test -p autocxx-gen`, does not have it. Building the \
             `autocxx-integration-tests` package (in this workspace, \
             `cargo build -p autocxx-integration-tests`) puts it there",
            dir.display(),
            TRYBUILD_CHILD_SEARCH_DEPTH - 1
        )
    })
}

/// The first `<ancestor>/<file_name>` that is a file, starting at `dir` itself
/// and climbing at most [`TRYBUILD_CHILD_SEARCH_DEPTH`] directories.
fn find_bin_in_ancestors(dir: &Path, file_name: &str) -> Option<PathBuf> {
    dir.ancestors()
        .take(TRYBUILD_CHILD_SEARCH_DEPTH)
        .map(|ancestor| ancestor.join(file_name))
        .find(|candidate| candidate.is_file())
}

/// Last resort for when the child cannot be run: build here, the way this
/// harness always used to. The diagnostics go wherever trybuild puts them and
/// cannot be recovered, so the error says why.
fn build_in_process(
    rs_path: &Path,
    rustflags: &[OsString],
    link_search: &Path,
    build_dir: &Path,
    rs_find_env: &[(String, OsString)],
    reason: &str,
) -> Result<(), String> {
    // Say so, once per process. Losing the compiler's diagnostics is the whole
    // thing the child process exists to prevent, and a build that then passes
    // says nothing at all - so whoever eventually hits a failure here would have
    // to work out from scratch why it came without them.
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        // Written straight to the process's stderr, not via eprintln!:
        // libtest's per-test capture hooks the std macros, so under
        // `cargo test` the macro form would land in a captured buffer
        // that is only shown for failing tests - and the whole point is
        // to be seen before anything fails. Write errors are ignored;
        // a warning that cannot be delivered has nowhere better to go.
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "warning: building generated Rust in this process, without capturing \
             the compiler's diagnostics, because {reason}."
        );
    });
    // Unlike the child, this has to go through the process environment, which
    // there is only one of - so this path takes a lock of its own. Holding a
    // lane is not enough: lanes are what let two fixture builds overlap, and two
    // of these overlapping would each see the other's variables.
    static IN_PROCESS: OnceCell<Mutex<()>> = OnceCell::new();
    let _serialized = IN_PROCESS
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // The variables are visible to the rest of the process for as long as this
    // takes, so each is put back afterwards, on the panicking path too. Leaving
    // `CARGO_ENCODED_RUSTFLAGS` behind would be worse than leaving `RUSTFLAGS`
    // behind: it outranks `RUSTFLAGS`, so a later unrelated build that set its
    // own would silently keep getting these instead. `CARGO_MANIFEST_DIR` is on
    // the list for the same reason - it is what the rest of this process is
    // told its own package is.
    let restore_env = [
        (
            "CARGO_ENCODED_RUSTFLAGS",
            std::env::var_os("CARGO_ENCODED_RUSTFLAGS"),
        ),
        ("RUSTFLAGS", std::env::var_os("RUSTFLAGS")),
        ("CARGO_MANIFEST_DIR", std::env::var_os("CARGO_MANIFEST_DIR")),
        (
            FIXTURE_LINK_SEARCH_VAR,
            std::env::var_os(FIXTURE_LINK_SEARCH_VAR),
        ),
        ("CARGO_TARGET_DIR", std::env::var_os("CARGO_TARGET_DIR")),
    ];
    std::env::set_var("CARGO_MANIFEST_DIR", FIXTURE_PACKAGE_DIR);
    std::env::set_var(FIXTURE_LINK_SEARCH_VAR, link_search);
    std::env::set_var("CARGO_TARGET_DIR", build_dir);
    std::env::set_var("CARGO_ENCODED_RUSTFLAGS", encoded_rustflags(rustflags));
    std::env::remove_var("RUSTFLAGS");
    for key in RS_FIND_KEYS {
        std::env::remove_var(key);
    }
    for (key, value) in rs_find_env {
        std::env::set_var(key, value);
    }
    // `TestCases` runs the build, and panics if it fails, when it drops - so the
    // drop has to happen inside the `catch_unwind`.
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let test_cases = trybuild::TestCases::new();
        test_cases.pass(rs_path);
    }));
    for (key, value) in restore_env {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
    match outcome {
        Ok(()) => Ok(()),
        Err(_) => Err(format!(
            "the generated Rust failed to build. The compiler's diagnostics could \
             not be captured because {reason}, so trybuild printed them to this \
             process's stderr - look for them there."
        )),
    }
}

/// Build failures can run to thousands of lines once every warning in the
/// generated code is included. Keep the tail, which is where the errors and any
/// summary are.
const MAX_DIAGNOSTIC_LINES: usize = 200;

fn summarize_rs_build_failure(child_output: &str) -> String {
    let lines: Vec<&str> = child_output
        .lines()
        // Our own handshake with the child, of no interest to whoever is reading
        // the failure.
        .filter(|line| line.trim() != TRYBUILD_CHILD_SENTINEL)
        .collect();
    keep_last_lines(&lines)
        .unwrap_or_else(|| "the build failed, but the child process printed nothing.".to_string())
}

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
/// had before this harness started capturing trybuild's output, and the reason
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
    .unwrap()
}

// A trait for objects which can check the output of the code creation
// process.
pub trait CodeCheckerFns {
    fn check_rust(&self, _rs: syn::File) -> Result<(), TestError> {
        Ok(())
    }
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
    .unwrap()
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
    .expect_err("Unexpected success");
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
    )
}

/// As [`run_test_expect_fail_with_error`], but insists on several things at
/// once, for a diagnostic which no single substring pins down - a C++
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
    let err = do_run_test(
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
    .expect_err("Unexpected success");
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
    )
}

/// As [`run_test_expect_fail_with_error_ex`], but insisting on several things
/// at once, and taking `extra_rust` for a test whose Rust needs items outside
/// `main` - a `#[subclass]` struct and its trait impls, say.
///
/// The failure a test pins this way need not be a build failure: the harness
/// builds the generated Rust in a child process and runs it, so a test whose
/// C++ is *meant* to kill the process at runtime lands here too, and the
/// child's own output is part of what `expected` is matched against. See
/// `test_throwing_copy_constructor_terminates_the_process`.
pub fn run_test_expect_fail_with_errors_ex(
    cxx_code: &str,
    header_code: &str,
    rust_code: TokenStream,
    directives: TokenStream,
    extra_rust: Option<TokenStream>,
    expected: &[&str],
) {
    let err = do_run_test(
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
    .expect_err("Unexpected success");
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
    let err = do_run_test(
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
    .expect_err("Unexpected success");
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
    /// The generated Rust code failed to build. Carries rustc's diagnostics as
    /// trybuild rendered them, truncated to the last `MAX_DIAGNOSTIC_LINES`
    /// lines.
    RsBuild(String),
    NoRs,
    RsFileOpen(std::io::Error),
    RsFileRead(std::io::Error),
    RsFileParse(syn::Error),
    RsCodeExaminationFail(String),
    CppCodeExaminationFail,
}

/// Hand-written rather than derived so that the build errors' diagnostics come
/// out verbatim. The derived `Debug` would escape every newline, turning the
/// compilers' output into one unreadable line in the panic message from
/// `.unwrap()` - which is precisely where a human needs to read it.
impl std::fmt::Debug for TestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TestError::AutoCxx(err) => write!(f, "AutoCxx({err:?})"),
            TestError::CppBuild(diagnostics) => {
                write!(f, "CppBuild: the C++ failed to build:\n{diagnostics}")
            }
            TestError::RsBuild(diagnostics) => {
                write!(
                    f,
                    "RsBuild: the generated Rust failed to build:\n{diagnostics}"
                )
            }
            TestError::NoRs => write!(f, "NoRs"),
            TestError::RsFileOpen(err) => write!(f, "RsFileOpen({err:?})"),
            TestError::RsFileRead(err) => write!(f, "RsFileRead({err:?})"),
            TestError::RsFileParse(err) => write!(f, "RsFileParse({err:?})"),
            TestError::RsCodeExaminationFail(msg) => write!(f, "RsCodeExaminationFail({msg:?})"),
            TestError::CppCodeExaminationFail => write!(f, "CppCodeExaminationFail"),
        }
    }
}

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

/// The [`BuilderContext`] used in autocxx's integration tests.
pub struct TestBuilderContext;

impl BuilderContext for TestBuilderContext {
    fn get_dependency_recorder() -> Option<Box<dyn RebuildDependencyRecorder>> {
        None
    }
}

pub fn do_run_test_manual(
    cxx_code: &str,
    header_code: &str,
    mut rust_code: TokenStream,
    builder_modifier: Option<BuilderModifier>,
    rust_code_checker: Option<CodeChecker>,
) -> Result<(), TestError> {
    init_logging();
    let builder_modifier = consider_forcing_wrapper_generation(builder_modifier);

    const HEADER_NAME: &str = "input.h";
    // Step 2: Write the C++ header snippet to a temp file
    let tdir = tempdir().unwrap();
    write_to_file(&tdir, HEADER_NAME, &format!("#pragma once\n{header_code}"));
    write_to_file(&tdir, "cxx.h", HEADER);

    rust_code.append_all(quote! {
        #[link(name="autocxx-demo")]
        extern "C" {}
    });
    info!("Unexpanded Rust: {}", rust_code);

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
        let cxx_code = format!("#include \"input.h\"\n#include \"cxxgen.h\"\n{cxx_code}");
        let cxx_path = write_to_file(&tdir, "input.cxx", &cxx_code);
        b.file(cxx_path);
    }

    let b = configure_builder(&mut b).out_dir(&target_dir);
    let b = if let Some(builder_modifier) = builder_modifier {
        builder_modifier.modify_cc_builder(b)
    } else {
        b
    };
    build_cpp(b.include(tdir.path()), "autocxx-demo").map_err(TestError::CppBuild)?;
    if KEEP_TEMPDIRS {
        println!("Generated .rs files: {generated_rs_files:?}");
    }
    // Step 8: use the trybuild crate to build the Rust file.
    let r = acquire_lane().build(
        &target_dir,
        "autocxx-demo",
        &tdir.path(),
        &["input.h", "cxx.h"],
        &rs_path,
        generated_rs_files,
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tdir.keep().to_str());
    }
    r.map_err(TestError::RsBuild)?;
    Ok(())
}

/// If AUTOCXX_FORCE_WRAPPER_GENERATION is set, always force both C++
/// and Rust side shims, for extra testing of obscure code paths.
fn consider_forcing_wrapper_generation(
    existing_builder_modifier: Option<BuilderModifier>,
) -> Option<BuilderModifier> {
    if std::env::var("AUTOCXX_FORCE_WRAPPER_GENERATION").is_err() {
        existing_builder_modifier
    } else {
        Some(Box::new(ForceWrapperGeneration(existing_builder_modifier)))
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

/// Tests for how the harness finds the process it builds generated Rust in.
///
/// These build directory trees by hand rather than looking at a real one,
/// because the shapes that matter are cargo's and change between releases: the
/// per-unit layout below is the one cargo started using on nightly, where a test
/// binary that used to sit in `<profile>/deps` is five directories further down.
#[cfg(test)]
mod tests {
    use super::{
        encoded_rustflags, find_bin_in_ancestors, find_trybuild_child_bin, fixture_rustflags,
        OsString, TRYBUILD_CHILD_SEARCH_DEPTH,
    };
    use std::path::MAIN_SEPARATOR;
    use tempfile::tempdir;

    /// Lays out `dirs` under a temporary root and puts `helper` in the root's
    /// `debug` directory, the way cargo puts a package's binaries there.
    fn profile_dir_with(exe_dir: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempdir().unwrap();
        let profile = root.path().join("target").join("debug");
        std::fs::create_dir_all(profile.join(exe_dir)).unwrap();
        std::fs::write(profile.join("autocxx-trybuild-child"), "").unwrap();
        let exe_dir = profile.join(exe_dir);
        (root, exe_dir)
    }

    #[test]
    fn finds_the_helper_in_cargos_classic_layout() {
        let (_root, exe_dir) = profile_dir_with("deps");
        assert!(find_bin_in_ancestors(&exe_dir, "autocxx-trybuild-child").is_some());
    }

    /// The layout that broke this: `<profile>/build/<package>/<hash>/out`.
    #[test]
    fn finds_the_helper_in_cargos_per_unit_layout() {
        let (_root, exe_dir) = profile_dir_with("build/autocxx-integration-tests/8966641ba8/out");
        assert!(find_bin_in_ancestors(&exe_dir, "autocxx-trybuild-child").is_some());
    }

    /// The search is bounded, so that a stray file further up the filesystem is
    /// never mistaken for the helper. The tree here is deeper than
    /// [`TRYBUILD_CHILD_SEARCH_DEPTH`], and raising that would rightly break it.
    #[test]
    fn does_not_climb_out_of_the_target_directory() {
        let root = tempdir().unwrap();
        let mut deep = root.path().to_owned();
        for level in 0..=TRYBUILD_CHILD_SEARCH_DEPTH {
            deep.push(format!("level{level}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.path().join("autocxx-trybuild-child"), "").unwrap();
        assert!(find_bin_in_ancestors(&deep, "autocxx-trybuild-child").is_none());
    }

    #[test]
    fn does_not_mistake_a_directory_for_the_helper() {
        let root = tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("autocxx-trybuild-child")).unwrap();
        assert!(find_bin_in_ancestors(root.path(), "autocxx-trybuild-child").is_none());
    }

    /// The harness and its tests write to the environment while other tests are
    /// running, so discovery must not depend on anything they could have left
    /// there. `OUT_DIR` is the one that names a directory of exactly the shape
    /// the helper lives in, and `gen/cmd`'s tests set it to a temporary
    /// directory of their own.
    #[test]
    fn a_polluted_environment_does_not_change_what_is_found() {
        let before = find_trybuild_child_bin();
        let elsewhere = tempdir().unwrap();
        let restore = std::env::var_os("OUT_DIR");
        std::env::set_var("OUT_DIR", elsewhere.path());
        let polluted = find_trybuild_child_bin();
        match restore {
            Some(restore) => std::env::set_var("OUT_DIR", restore),
            None => std::env::remove_var("OUT_DIR"),
        }
        assert_eq!(
            before.as_ref().map(|found| found.as_path()),
            polluted.as_ref().map(|found| found.as_path()),
            "OUT_DIR changed where the helper was looked for"
        );
    }

    /// The arguments cargo will hand rustc: what the harness composed, put
    /// through the encoding and taken back out again. Compared as a list rather
    /// than as one joined string, because joining is exactly what loses the
    /// boundaries these tests are about - `["--cfg trybuild"]` and `["--cfg",
    /// "trybuild"]` join to the same thing and encode to different ones.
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
        for asan in [false, true] {
            let args = decoded(&fixture_rustflags(asan));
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

    /// Exactly the arguments this harness passed when it composed `$RUSTFLAGS`
    /// by hand and cargo split it again, less the search path - including the
    /// two trybuild used to append for us, which the encoded channel makes
    /// cargo ignore.
    #[test]
    fn the_flags_are_the_ones_a_fixture_always_built_with() {
        assert_eq!(
            decoded(&fixture_rustflags(false)),
            ["-Cdebuginfo=1", "--cfg", "trybuild", "-A", "dead_code"]
        );
        assert_eq!(
            decoded(&fixture_rustflags(true)),
            [
                "-Cdebuginfo=1",
                "-Z",
                "sanitizer=address",
                "-Clinker=clang++",
                "-Clink-arg=-fuse-ld=lld",
                "--cfg",
                "trybuild",
                "-A",
                "dead_code"
            ]
        );
    }
}
