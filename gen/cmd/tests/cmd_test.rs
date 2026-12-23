// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{fs::File, io::Write, path::Path};

use indexmap::map::IndexMap as HashMap;

use assert_cmd::Command;
use autocxx_integration_tests::{build_from_folder, RsFindMode, TestError};
use itertools::Itertools;
use tempfile::{tempdir, TempDir};

static MAIN_RS: &str = concat!(
    include_str!("../../../demo/src/main.rs"),
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);
static INPUT_H: &str = include_str!("../../../demo/src/input.h");
static BLANK: &str = "// Blank autocxx placeholder";

static MAIN2_RS: &str = concat!(
    include_str!("data/main2.rs"),
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);
static DIRECTIVE1_RS: &str = include_str!("data/directive1.rs");
static DIRECTIVE2_RS: &str = include_str!("data/directive2.rs");
static INPUT2_H: &str = include_str!("data/input2.h");
static INPUT3_H: &str = include_str!("data/input3.h");
static CXX_VOCABULARY_H: &str = include_str!("data/cxx_vocabulary.h");
static CXX_VOCABULARY_RS: &str = include_str!("data/cxx_vocabulary.rs");
static RESERVED_RUST_TYPE_H: &str = include_str!("data/reserved_rust_type.h");
static RESERVED_RUST_TYPE_RS: &str = include_str!("data/reserved_rust_type.rs");

/// The fixture for [`test_gen_archive_with_discovered_extern_rust_fn`]: an
/// ordinary `include_cpp!` plus an `extern_rust_function` outside it, which the
/// codegen discovers and appends to the block's config.
///
/// The archive is keyed on that config, so this is the shape which proves the
/// key the codegen files bindings under is the key the macro looks them up by.
static EXTERN_RUST_FN_RS: &str = concat!(
    "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate!(\"DoMath\")
}

#[autocxx::extern_rust::extern_rust_function]
pub fn called_from_cpp() {}

fn main() {
    assert_eq!(ffi::DoMath(4), 12);
}
",
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);

/// The fixture for [`test_gen_nested_mod`]: an `include_cpp!` written inside a
/// `mod`, which the file's `include!` has to reach.
///
/// The generated file is named after the block, not after where the block sits,
/// so the name a nested block computes is the name the codegen wrote - this is
/// the shape which proves it.
static NESTED_MOD_RS: &str = concat!(
    "
mod inner {
    autocxx::include_cpp! {
        #include \"input.h\"
        safety!(unsafe_ffi)
        generate!(\"DoMath\")
    }
    pub use ffi::DoMath;
}

fn main() {
    assert_eq!(inner::DoMath(4), 12);
}
",
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);

/// The fixture for [`test_gen_nested_mod_with_discovered_extern_rust_fn`]: the
/// same nested block, plus an `extern_rust_function` outside it for the codegen
/// to discover.
///
/// A discovery pass which only looked at the top level would conclude this file
/// has no block at all and make one, which is a second block named `ffi` beside
/// the real one - and bindings nothing includes.
static NESTED_MOD_EXTERN_RUST_FN_RS: &str = concat!(
    "
mod inner {
    autocxx::include_cpp! {
        #include \"input.h\"
        safety!(unsafe_ffi)
        generate!(\"DoMath\")
    }
    pub use ffi::DoMath;
}

#[autocxx::extern_rust::extern_rust_function]
pub fn called_from_cpp() {}

fn main() {
    assert_eq!(inner::DoMath(4), 12);
}
",
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);

const KEEP_TEMPDIRS: bool = true;

/// The fixture for [`test_asan_working_as_expected_for_cpp_from_folder`]: a
/// header, the translation unit which does the damage, and a `main` which calls
/// it through autocxx.
///
/// The write is in C++, in a file of its own, because that is the half of the
/// build this canary is about. Both `volatile`s are load-bearing: on the size,
/// so that the compiler cannot see the access is out of bounds and refuse it at
/// compile time under `-Werror`; on the pointee, so that a store nothing reads
/// survives the `opt_level(1)` these fixtures compile at - without it the write
/// is deleted as dead and the sanitizer has nothing to report, with or without
/// instrumentation.
static DOOM_H: &str = "
#pragma once
void scribble_past_the_end();
";
static DOOM_CC: &str = "
#include \"input.h\"
#include <cstddef>
static volatile std::size_t one = 1;
void scribble_past_the_end() {
    volatile char* p = new char[one];
    p[one] = 'x';
    delete[] const_cast<char*>(p);
}
";
static DOOM_RS: &str = concat!(
    "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate!(\"scribble_past_the_end\")
}

fn main() {
    ffi::scribble_past_the_end();
}
",
    "#[link(name = \"autocxx-demo\")]\nextern \"C\" {}"
);

/// The fixture for [`test_wasm_target_keeps_functions`]: a class with an inline
/// method and a free function, which must both survive being parsed for a
/// `wasm32-*` target.
///
/// It includes no system header, because nothing here has a wasi sysroot for
/// clang to find one in: the point is what the triple alone does to a header
/// clang can read either way.
static WASM_H: &str = "
#pragma once

struct Point {
  int x;
  int y;
};

class Rect {
public:
  Point top_left;
  Point bottom_right;
  int width() const { return bottom_right.x - top_left.x; }
};

inline int stretch(int by) { return by * 2; }
";
static WASM_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe)
    generate_pod!(\"Rect\")
    generate!(\"stretch\")
}

fn main() {}
";

/// `std::function` in the shape MSVC's library gives it, which no other
/// platform has: a defined class template over the function type, so bindgen
/// names each instantiation where libc++ and libstdc++ leave a blob. Nothing
/// compiles it, which would meet the platform's own `std::function`.
static MSVC_FUNCTION_H: &str = "
#pragma once
#include <cstdint>
namespace std {
template <class F> struct _Get_function_impl { struct type { void* p[8]; }; };
template <class F> class function : public _Get_function_impl<F>::type {
public:
    function() {}
};
}
namespace fv {
struct Item { int32_t v; };
using Callback = std::function<void(int32_t)>;
using Listener = std::function<void(int32_t)>;
Callback make_callback();
void take_callback(const Callback& c);
void keep_callback(Callback c);
void take_listener(const Listener& l);
std::function<void(int32_t)> recorder();
std::function<Item()> returns_class();
std::function<void(int32_t)>& mutable_return();
}
";
static MSVC_FUNCTION_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate_ns!(\"fv\")
}

fn main() {}
";

/// Classes holding a base both as a virtual base and as a base subobject of
/// their own, which the MSVC compiler cannot copy or move implicitly, beside
/// classes deriving from and containing one and classes writing their copies
/// out. No system header, so that clang parses it for any target.
static VIRTUAL_BASE_HELD_TWICE_H: &str = "
#pragma once
struct MxTop { int v; };
struct MxShared : virtual MxTop { int s; };
struct MxLeft : MxTop { int l; };
struct MxMixed : MxShared, MxLeft { int m; };
struct MxDerived : MxMixed { int d; };
struct MxHolder { MxMixed held; };
struct MxWritten : MxShared, MxLeft {
    MxWritten() {}
    MxWritten(const MxWritten& other) : MxTop(static_cast<const MxShared&>(other)),
        MxShared(other), MxLeft(other) {}
    MxWritten(MxWritten&& other) : MxTop(static_cast<MxShared&&>(other)),
        MxShared(static_cast<MxShared&&>(other)), MxLeft(static_cast<MxLeft&&>(other)) {}
};
struct MxDefaulted : MxShared, MxLeft {
    MxDefaulted() {}
    MxDefaulted(MxDefaulted&) = default;
};
struct MxDefaultedConst : MxShared, MxLeft {
    MxDefaultedConst() {}
    MxDefaultedConst(const MxDefaultedConst&) = default;
    MxDefaultedConst(MxDefaultedConst&&) = default;
};
struct MxOnePath : MxShared { int o; };
template <class T> struct MxExtra { T e; };
struct MxSharedExtra : virtual MxTop, MxExtra<int> {
    MxSharedExtra() {}
    MxSharedExtra(const MxSharedExtra& other) : MxTop(other), MxExtra<int>(other) {}
    MxSharedExtra(MxSharedExtra&& other) : MxTop(static_cast<MxTop&&>(other)),
        MxExtra<int>(static_cast<MxExtra<int>&&>(other)) {}
};
struct MxMixedExtra : MxSharedExtra, MxLeft { int x; };
";
static VIRTUAL_BASE_HELD_TWICE_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate!(\"MxTop\")
    generate!(\"MxShared\")
    generate!(\"MxLeft\")
    generate!(\"MxMixed\")
    generate!(\"MxDerived\")
    generate!(\"MxHolder\")
    generate!(\"MxWritten\")
    generate!(\"MxDefaulted\")
    generate!(\"MxDefaultedConst\")
    generate!(\"MxOnePath\")
    generate!(\"MxSharedExtra\")
    generate!(\"MxMixedExtra\")
}

fn main() {}
";

/// One half of the fixture for the output-collision tests: an `include_cpp!`
/// with no `name!`, so it takes the default module name and hence the default
/// output filename.
static UNNAMED_DOMATH_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate!(\"DoMath\")
}

fn main() {}
";

/// The other half: also unnamed, so it computes the same output filename, but
/// generating a different API so the two files' contents differ.
static UNNAMED_GOAT_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    safety!(unsafe_ffi)
    generate!(\"Goat\")
}

fn main() {}
";

/// One half of the fixture for [`test_output_names_which_reach_one_file_are_refused`]:
/// a named block, so the two inputs compute plainly different filenames and only
/// the filesystem can see that both reach one file.
#[cfg(unix)]
static NAMED_ALPHA_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    name!(alpha)
    safety!(unsafe_ffi)
    generate!(\"DoMath\")
}

fn main() {}
";

/// The other half, named differently and generating a different API.
#[cfg(unix)]
static NAMED_BETA_RS: &str = "
use autocxx::prelude::*;
include_cpp! {
    #include \"input.h\"
    name!(beta)
    safety!(unsafe_ffi)
    generate!(\"Goat\")
}

fn main() {}
";

#[test]
fn test_help() -> Result<(), Box<dyn std::error::Error>> {
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("-h").assert().success();
    Ok(())
}

enum RsGenMode {
    Single,
    Archive,
}

fn base_test<F>(
    tmp_dir: &TempDir,
    rs_gen_mode: &RsGenMode,
    arg_modifier: F,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut Command),
{
    let mut standard_files = HashMap::new();
    standard_files.insert("input.h", INPUT_H.as_bytes());
    standard_files.insert("main.rs", MAIN_RS.as_bytes());
    let result = base_test_ex(
        tmp_dir,
        rs_gen_mode,
        arg_modifier,
        standard_files,
        vec!["main.rs"],
    );
    assert_contentful(tmp_dir, "gen0.cc");
    result
}

fn base_test_ex<F>(
    tmp_dir: &TempDir,
    rs_gen_mode: &RsGenMode,
    arg_modifier: F,
    files_to_write: HashMap<&str, &[u8]>,
    files_to_process: Vec<&str>,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut Command),
{
    let demo_code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&demo_code_dir).unwrap();
    for (filename, content) in files_to_write {
        write_to_file(&demo_code_dir, filename, content);
    }
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    arg_modifier(&mut cmd);
    cmd.arg("--inc")
        .arg(demo_code_dir.to_str().unwrap())
        .arg("--outdir")
        .arg(tmp_dir.path().to_str().unwrap())
        .arg("--gen-cpp")
        .arg("--generate-cxx-h");
    cmd.arg(match rs_gen_mode {
        RsGenMode::Single => "--gen-rs-include",
        RsGenMode::Archive => "--gen-rs-archive",
    });
    for file in files_to_process {
        cmd.arg(demo_code_dir.join(file));
    }
    let output = cmd.output();
    if let Ok(output) = output {
        eprintln!("Cmd stdout: {:?}", std::str::from_utf8(&output.stdout));
        eprintln!("Cmd stderr: {:?}", std::str::from_utf8(&output.stderr));
    }
    cmd.assert().success();
    Ok(())
}

#[test]
fn test_gen() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Single, |_| {})?;
    std::env::set_var("OUT_DIR", tmp_dir.path().to_str().unwrap());
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("autocxx-ffi-default-gen.rs")],
        &["gen0.cc"],
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

/// The canary for the C++ half of `AUTOCXX_ASAN` on this path, which is the one
/// autocxx's own builder never sees: everything here compiles its C++ with a
/// `cc::Build` [`build_from_folder`] makes itself, so a fixture's C++ was built
/// bare while its Rust was instrumented, and corruption like the below was
/// written and never reported.
///
/// A no-op unless `AUTOCXX_ASAN` is set, exactly as the integration suite's two
/// doom tests are. It insists on a *sanitizer report*, not merely a failure: a
/// fixture which failed to compile would satisfy the second and prove nothing.
#[test]
fn test_asan_working_as_expected_for_cpp_from_folder() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os("AUTOCXX_ASAN").is_none() {
        return Ok(());
    }
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", DOOM_H.as_bytes());
    files.insert("doom.cc", DOOM_CC.as_bytes());
    files.insert("main.rs", DOOM_RS.as_bytes());
    base_test_ex(&tmp_dir, &RsGenMode::Single, |_| {}, files, vec!["main.rs"])?;
    let err = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("autocxx-ffi-default-gen.rs")],
        &["gen0.cc", "demo/doom.cc"],
        RsFindMode::AutocxxRs,
    )
    .expect_err("the C++ wrote past the end of a heap allocation and nothing objected");
    let report = format!("{err:?}");
    // The first says the fixture was built and then run, which
    // rules out the whole build-failure path: a C++ compiler's own diagnostics
    // come back through this same error, and a compiler that was itself
    // sanitized could otherwise supply the other two words.
    for expected in [
        "Test case failed at runtime",
        "AddressSanitizer",
        "heap-buffer-overflow",
    ] {
        assert!(
            report.contains(expected),
            "the fixture failed without mentioning {expected:?}, so this says nothing \
             about the sanitizer: {report}"
        );
    }
    Ok(())
}

#[test]
fn test_gen_archive() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Archive, |_| {})?;
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &["gen0.cc"],
        RsFindMode::AutocxxRsArchive,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

/// An archive build of a file whose `include_cpp!` the codegen augments before
/// writing the archive - here with a discovered `extern_rust_function`.
///
/// The other archive tests all use `demo/src/main.rs`, whose config the codegen
/// leaves exactly as written, so they say nothing about which version of the
/// config the key is taken from.
#[test]
fn test_gen_archive_with_discovered_extern_rust_fn() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", INPUT_H.as_bytes());
    files.insert("main.rs", EXTERN_RUST_FN_RS.as_bytes());
    base_test_ex(
        &tmp_dir,
        &RsGenMode::Archive,
        |_| {},
        files,
        vec!["main.rs"],
    )?;
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &["gen0.cc"],
        RsFindMode::AutocxxRsArchive,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_gen_nested_mod() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", INPUT_H.as_bytes());
    files.insert("main.rs", NESTED_MOD_RS.as_bytes());
    base_test_ex(&tmp_dir, &RsGenMode::Single, |_| {}, files, vec!["main.rs"])?;
    std::env::set_var("OUT_DIR", tmp_dir.path().to_str().unwrap());
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("autocxx-ffi-default-gen.rs")],
        &["gen0.cc"],
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_gen_nested_mod_with_discovered_extern_rust_fn() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", INPUT_H.as_bytes());
    files.insert("main.rs", NESTED_MOD_EXTERN_RUST_FN_RS.as_bytes());
    base_test_ex(&tmp_dir, &RsGenMode::Single, |_| {}, files, vec!["main.rs"])?;
    // The block these bindings are for is the nested one - there is no other -
    // so the discovered function has reached it. Had it gone to a block
    // synthesised beside it, this file would be that block's and would not
    // name the function.
    let bindings = std::fs::read_to_string(tmp_dir.path().join("autocxx-ffi-default-gen.rs"))?;
    assert!(
        bindings.contains("called_from_cpp"),
        "the discovered function did not reach the block"
    );
    std::env::set_var("OUT_DIR", tmp_dir.path().to_str().unwrap());
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("autocxx-ffi-default-gen.rs")],
        &["gen0.cc"],
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_gen_archive_first_entry() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Archive, |_| {})?;
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &["gen0.cc"],
        RsFindMode::Custom(Box::new(|path: &Path| {
            vec![(
                "AUTOCXX_RS_JSON_ARCHIVE".to_string(),
                std::env::join_paths([&path.join("gen.rs.json"), Path::new("/nonexistent")])
                    .unwrap(),
            )]
        })),
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_gen_archive_second_entry() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Archive, |_| {})?;
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &["gen0.cc"],
        RsFindMode::Custom(Box::new(|path: &Path| {
            vec![(
                "AUTOCXX_RS_JSON_ARCHIVE".to_string(),
                std::env::join_paths([Path::new("/nonexistent"), &path.join("gen.rs.json")])
                    .unwrap(),
            )]
        })),
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_gen_archive_without_the_block_is_a_compile_error() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Archive, |_| {})?;
    // An archive the codegen tool wrote for some other version of the block.
    std::fs::write(tmp_dir.path().join("gen.rs.json"), "{}")?;
    let err = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &["gen0.cc"],
        RsFindMode::AutocxxRsArchive,
    )
    .expect_err("the archive holds no bindings for the block");
    let TestError::RsBuild(diagnostics) = err else {
        panic!("expected the Rust build to fail, but got {err:?}");
    };
    assert!(
        diagnostics.contains("is keyed for this include_cpp! block"),
        "{diagnostics}"
    );
    assert!(!diagnostics.contains("panicked"), "{diagnostics}");
    Ok(())
}

#[test]
fn test_gen_multiple_in_archive() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;

    let mut files = HashMap::new();
    files.insert("input2.h", INPUT2_H.as_bytes());
    files.insert("input3.h", INPUT3_H.as_bytes());
    files.insert("main.rs", MAIN2_RS.as_bytes());
    files.insert("directive1.rs", DIRECTIVE1_RS.as_bytes());
    files.insert("directive2.rs", DIRECTIVE2_RS.as_bytes());
    base_test_ex(
        &tmp_dir,
        &RsGenMode::Archive,
        |cmd| {
            cmd.arg("--generate-exact").arg("8");
        },
        files,
        vec!["directive1.rs", "directive2.rs"],
    )?;
    // We've asked to create 8 C++ files, mostly blank. Build 'em all.
    let cpp_files = (0..7).map(|id| format!("gen{id}.cc")).collect_vec();
    let cpp_files = cpp_files
        .iter()
        .map(std::string::String::as_str)
        .collect_vec();
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &cpp_files,
        RsFindMode::AutocxxRsArchive,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

/// One block generated under both naming modes gives two headers for the same
/// configuration. A translation unit including both has to see its helpers
/// defined once, so the guard follows the configuration, not the file name.
#[test]
fn test_same_block_under_both_header_names_in_one_unit() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Single, |_| {})?;
    std::fs::create_dir(tmp_dir.path().join("exact"))?;
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("--inc")
        .arg(tmp_dir.path().join("demo"))
        .arg("--outdir")
        .arg(tmp_dir.path().join("exact"))
        .arg("--gen-cpp")
        .arg("--generate-exact")
        .arg("2")
        .arg(tmp_dir.path().join("demo/main.rs"))
        .assert()
        .success();
    write_to_file(
        tmp_dir.path(),
        "both.cc",
        b"#include \"autocxxgen_ffi.h\"\n#include \"exact/autocxxgen0.h\"\n",
    );
    std::env::set_var("OUT_DIR", tmp_dir.path().to_str().unwrap());
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("autocxx-ffi-default-gen.rs")],
        &["gen0.cc", "both.cc"],
        RsFindMode::AutocxxRs,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

/// The headers of two different blocks included in one translation unit both
/// contribute their declarations: to a generated source, their functions, and
/// to any other translation unit, the headers they include.
#[test]
fn test_two_blocks_headers_in_one_unit() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input2.h", INPUT2_H.as_bytes());
    files.insert("input3.h", INPUT3_H.as_bytes());
    files.insert("main.rs", MAIN2_RS.as_bytes());
    files.insert("directive1.rs", DIRECTIVE1_RS.as_bytes());
    files.insert("directive2.rs", DIRECTIVE2_RS.as_bytes());
    base_test_ex(
        &tmp_dir,
        &RsGenMode::Archive,
        |cmd| {
            cmd.arg("--generate-exact").arg("4");
        },
        files,
        vec!["directive1.rs", "directive2.rs"],
    )?;
    let headers = ["autocxxgen0.h", "autocxxgen1.h"]
        .iter()
        .map(|h| std::fs::read_to_string(tmp_dir.path().join(h)).unwrap())
        .join("\n");
    let wrapper = |function: &str| {
        let start = headers
            .find(&format!("{function}_autocxx_wrapper_"))
            .unwrap_or_else(|| panic!("no wrapper for {function}"));
        headers[start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
    };
    let unit = format!(
        "#define AUTOCXX_GENERATED_SOURCE\n#include \"autocxxgen0.h\"\n#include \"autocxxgen1.h\"\nvoid both_blocks() {{ static_cast<void>(&{}); static_cast<void>(&{}); }}\n",
        wrapper("get_hello"),
        wrapper("get_goodbye"),
    );
    write_to_file(tmp_dir.path(), "both.cc", unit.as_bytes());
    write_to_file(
        tmp_dir.path(),
        "both_users.cc",
        b"#include \"autocxxgen0.h\"\n#include \"autocxxgen1.h\"\nstd::string both_users() { return get_hello() + get_goodbye(); }\n",
    );
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen.rs.json")],
        &[
            "gen0.cc",
            "gen1.cc",
            "gen2.cc",
            "gen3.cc",
            "both.cc",
            "both_users.cc",
        ],
        RsFindMode::AutocxxRsArchive,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

#[test]
fn test_include_prefixes() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Single, |cmd| {
        cmd.arg("--cxx-h-path")
            .arg("foo/")
            .arg("--cxxgen-h-path")
            .arg("bar/")
            .arg("--generate-exact")
            .arg("3")
            .arg("--fix-rs-include-name");
    })?;
    assert_contains(&tmp_dir, "autocxxgen0.h", "foo/cxx.h");
    // Currently we don't test cxxgen-h-path because we build the demo code
    // which doesn't refer to generated cxx header code.
    Ok(())
}

#[test]
fn test_gen_fixed_num() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let depfile = tmp_dir.path().join("test.d");
    base_test(&tmp_dir, &RsGenMode::Single, |cmd| {
        cmd.arg("--generate-exact")
            .arg("2")
            .arg("--fix-rs-include-name")
            .arg("--depfile")
            .arg(depfile);
    })?;
    assert_contentful(&tmp_dir, "gen0.cc");
    assert_contentful(&tmp_dir, "gen0.h");
    assert_not_contentful(&tmp_dir, "gen1.cc");
    assert_contentful(&tmp_dir, "autocxxgen0.h");
    assert_not_contentful(&tmp_dir, "gen1.h");
    assert_not_contentful(&tmp_dir, "autocxxgen1.h");
    assert_contentful(&tmp_dir, "gen0.include.rs");
    assert_contentful(&tmp_dir, "test.d");
    let r = build_from_folder(
        tmp_dir.path(),
        &tmp_dir.path().join("demo/main.rs"),
        vec![tmp_dir.path().join("gen0.include.rs")],
        &["gen0.cc"],
        RsFindMode::AutocxxRsFile,
    );
    if KEEP_TEMPDIRS {
        println!("Tempdir: {:?}", tmp_dir.keep().to_str());
    }
    r.unwrap();
    Ok(())
}

/// The Rust we write out has to announce itself as machine-written to the tools
/// which look for that, rustfmt among them. rustfmt only scans the first five
/// lines for the `@generated` token and only honours it in a comment, so the
/// marker has to open the file. It also has to name the autocxx which produced
/// the file, so that a stale generated file can be recognised as stale.
#[test]
fn test_gen_rs_has_generated_marker() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    base_test(&tmp_dir, &RsGenMode::Single, |_| {})?;
    let rs = std::fs::read_to_string(tmp_dir.path().join("autocxx-ffi-default-gen.rs"))?;
    let first_line = rs.lines().next().unwrap_or_default();
    // The rest of the file is one enormous line of tokens, so quote only enough
    // of it to see what went wrong.
    let opening: String = first_line.chars().take(120).collect();
    assert!(
        first_line.starts_with("// ") && first_line.contains("@generated"),
        "the generated Rust does not open with an @generated comment; it starts: {opening}"
    );
    // autocxx-gen pins autocxx-engine to its own version exactly, so our
    // version is the version of the engine which wrote that file.
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        first_line.contains(version),
        "the @generated marker does not name the autocxx version {version}; it starts: {opening}"
    );
    Ok(())
}

/// Parsing for a `wasm32-*` target must bind the same declarations as parsing
/// for any other, which it did not: clang's WebAssembly driver parses with
/// `-fvisibility=hidden`, bindgen drops every function whose visibility is not
/// `default`, and the result was a POD struct with none of its methods, no
/// function at all and no diagnostic anywhere. See google/autocxx#1508.
///
/// cargo sets `TARGET` for a build script and bindgen reads the triple from
/// there, so setting it is the whole of the repro. Nothing compiles the result,
/// which would need a wasi sysroot; what is being tested is what the triple
/// alone costs the bindings.
#[test]
fn test_wasm_target_keeps_functions() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", WASM_H.as_bytes());
    files.insert("main.rs", WASM_RS.as_bytes());
    base_test_ex(
        &tmp_dir,
        &RsGenMode::Single,
        |cmd| {
            cmd.env("TARGET", "wasm32-wasip1");
        },
        files,
        vec!["main.rs"],
    )?;
    let rs = std::fs::read_to_string(tmp_dir.path().join("autocxx-ffi-default-gen.rs"))?;
    // A libclang without frontend support for the triple would have failed the
    // command itself, above, rather than reaching either of these.
    assert!(
        rs.contains("fn width"),
        "no method was bound for a wasm32 target; the bindings are {} bytes",
        rs.len()
    );
    assert!(
        rs.contains("fn stretch"),
        "no free function was bound for a wasm32 target; the bindings are {} bytes",
        rs.len()
    );
    Ok(())
}

/// A typedef of a `std::function` is the function value type of its
/// signature under its own name with MSVC's library as with the others, and
/// the shapes refused there are refused with the same notes. Run on every
/// platform against a header in that library's shape.
#[test]
fn test_function_value_in_msvc_shape() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let mut files = HashMap::new();
    files.insert("input.h", MSVC_FUNCTION_H.as_bytes());
    files.insert("main.rs", MSVC_FUNCTION_RS.as_bytes());
    base_test_ex(&tmp_dir, &RsGenMode::Single, |_| {}, files, vec!["main.rs"])?;
    let rs = std::fs::read_to_string(tmp_dir.path().join("autocxx-ffi-default-gen.rs"))?;
    let tokens = rs.replace(' ', "");
    for expected in [
        "implUniquePtr<Callback>{}",
        "pubfntake_callback(c:&Callback);",
        "pubfntake_listener(l:&Listener);",
        "pubfncall(self:&output::fv::Callback,arg0:i32)->::core::result::Result<(),autocxx::Exception>",
        "pubfnis_empty(self:&output::fv::Callback)->bool",
        "pubfncopy(self:&output::fv::Callback)->::core::result::Result<cxx::UniquePtr<output::fv::Callback>,autocxx::Exception>",
        "pubfnkeep_callback(c:impl::core::ops::Fn(i32)+::core::marker::Send+::core::marker::Sync+'static)",
        "pubfnkeep_callback_fn(c:&output::fv::Callback)->::core::result::Result<(),autocxx::Exception>",
    ] {
        assert!(tokens.contains(expected), "no `{expected}` in {rs}");
    }
    // `make_callback`, returning the typedef, and `recorder`, spelling the
    // signature out, alike.
    assert_eq!(
        tokens.matches("()->UniquePtr<Callback>;").count(),
        2,
        "{rs}"
    );
    assert!(!tokens.contains("AutocxxConcrete"), "{rs}");
    for note in [
        "it returns a class or enum by value",
        "std::function is not supported by bindgen or cxx",
    ] {
        assert!(rs.contains(note), "no note saying `{note}` in {rs}");
    }
    Ok(())
}

/// Where [`generate_virtual_base_held_twice`] is told the target.
enum TargetFrom {
    /// cargo's `TARGET`, which clang then parses for too.
    Cargo,
    /// A `--target` clang argument, with no `TARGET` set.
    ClangArgument,
}

/// The Rust generated for [`VIRTUAL_BASE_HELD_TWICE_H`] for `target`.
fn generate_virtual_base_held_twice(
    target: &str,
    from: &TargetFrom,
) -> Result<String, Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let demo_code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&demo_code_dir)?;
    write_to_file(
        &demo_code_dir,
        "input.h",
        VIRTUAL_BASE_HELD_TWICE_H.as_bytes(),
    );
    write_to_file(
        &demo_code_dir,
        "main.rs",
        VIRTUAL_BASE_HELD_TWICE_RS.as_bytes(),
    );
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("--inc")
        .arg(&demo_code_dir)
        .arg("--outdir")
        .arg(tmp_dir.path())
        .arg("--gen-rs-include")
        .arg(demo_code_dir.join("main.rs"));
    match from {
        TargetFrom::Cargo => {
            cmd.env("TARGET", target);
        }
        TargetFrom::ClangArgument => {
            cmd.env_remove("TARGET")
                .arg("--")
                .arg(format!("--target={target}"));
        }
    }
    cmd.assert().success();
    Ok(std::fs::read_to_string(
        tmp_dir.path().join("autocxx-ffi-default-gen.rs"),
    )?)
}

/// `CopyNew` or `MoveNew` implemented for `class` in the generated Rust.
fn implements(rs: &str, constructor: &str, class: &str) -> bool {
    rs.replace(' ', "")
        .contains(&format!("{constructor}foroutput::{class}{{"))
}

/// Where the MSVC compiler builds the generated C++, a class holding a base
/// both as a virtual base and as a base subobject of its own gets no implicit
/// copy or move constructor, and says why; so does a class deriving from one,
/// and one holding one gets none for want of the member's. Constructors the
/// class writes out stay. Run on every platform: nothing compiles the result.
#[test]
fn test_virtual_base_held_twice_on_msvc() -> Result<(), Box<dyn std::error::Error>> {
    assert_virtual_base_held_twice_on_msvc(&generate_virtual_base_held_twice(
        "x86_64-pc-windows-msvc",
        &TargetFrom::Cargo,
    )?);
    Ok(())
}

/// The same where `autocxx-gen` is told the target only through clang's
/// arguments, as when generating for another machine.
#[test]
fn test_virtual_base_held_twice_on_msvc_by_clang_argument() -> Result<(), Box<dyn std::error::Error>>
{
    assert_virtual_base_held_twice_on_msvc(&generate_virtual_base_held_twice(
        "x86_64-pc-windows-msvc",
        &TargetFrom::ClangArgument,
    )?);
    Ok(())
}

fn assert_virtual_base_held_twice_on_msvc(rs: &str) {
    let note =
        "both as a virtual base and as a base subobject of its own, and the MSVC compiler rejects";
    // The copy and move constructors of `MxMixed`, `MxDerived`,
    // `MxDefaultedConst` and `MxMixedExtra` and the copy constructor of
    // `MxDefaulted`, each on the struct and in the bridge.
    assert_eq!(rs.matches(note).count(), 18, "{rs}");
    for class in [
        "MxMixed",
        "MxDerived",
        "MxHolder",
        "MxDefaulted",
        "MxDefaultedConst",
        "MxMixedExtra",
    ] {
        for constructor in ["CopyNew", "MoveNew"] {
            assert!(
                !implements(rs, constructor, class),
                "{constructor} for {class} in {rs}"
            );
        }
    }
    assert!(
        rs.contains("C++ gives this type no copy constructor, because its field `held` of type `MxMixed` has no accessible copy constructor."),
        "{rs}"
    );
    assert!(
        rs.contains("This special member function was declared =default, and the class holds MxTop both as a virtual base"),
        "{rs}"
    );
    for class in [
        "MxWritten",
        "MxOnePath",
        "MxShared",
        "MxLeft",
        "MxSharedExtra",
    ] {
        for constructor in ["CopyNew", "MoveNew"] {
            assert!(
                implements(rs, constructor, class),
                "no {constructor} for {class} in {rs}"
            );
        }
    }
}

/// Elsewhere, even on Windows with the GNU toolchain, those classes are copied
/// and moved as any other.
#[test]
fn test_virtual_base_held_twice_elsewhere() -> Result<(), Box<dyn std::error::Error>> {
    let rs = generate_virtual_base_held_twice("x86_64-pc-windows-gnu", &TargetFrom::Cargo)?;
    assert!(!rs.contains("MSVC compiler rejects"), "{rs}");
    for class in [
        "MxMixed",
        "MxDerived",
        "MxHolder",
        "MxWritten",
        "MxOnePath",
        "MxDefaultedConst",
        "MxMixedExtra",
    ] {
        for constructor in ["CopyNew", "MoveNew"] {
            assert!(
                implements(&rs, constructor, class),
                "no {constructor} for {class} in {rs}"
            );
        }
    }
    Ok(())
}

/// `pretty!()` exists so that a human can read the generated Rust, so the
/// output has to actually be laid out over many lines - and it must not cost
/// the `@generated` marker its place on the first line, nor the run-to-run
/// reproducibility the marker's own test pins. That reproducibility holds
/// for a given resolved prettyplease version; a formatter upgrade may
/// legitimately move whitespace between releases.
#[test]
fn test_gen_rs_pretty() -> Result<(), Box<dyn std::error::Error>> {
    let generate = |pretty: bool| -> Result<String, Box<dyn std::error::Error>> {
        let tmp_dir = tempdir()?;
        let main_rs = if pretty {
            MAIN_RS.replace("safety!(unsafe_ffi)", "safety!(unsafe_ffi)\n    pretty!()")
        } else {
            MAIN_RS.to_string()
        };
        assert_eq!(
            main_rs.contains("pretty!()"),
            pretty,
            "the demo's include_cpp! no longer contains the line this test \
             rewrites, so it is not testing what it thinks it is"
        );
        let mut files = HashMap::new();
        files.insert("input.h", INPUT_H.as_bytes());
        files.insert("main.rs", main_rs.as_bytes());
        base_test_ex(&tmp_dir, &RsGenMode::Single, |_| {}, files, vec!["main.rs"])?;
        Ok(std::fs::read_to_string(
            tmp_dir.path().join("autocxx-ffi-default-gen.rs"),
        )?)
    };

    let terse = generate(false)?;
    let pretty = generate(true)?;

    // Without it, the whole mod is one line, under the marker.
    assert!(
        terse.lines().count() <= 2,
        "the bindings already span {} lines without pretty!(), so this test can \
         no longer tell whether pretty!() did anything",
        terse.lines().count()
    );
    assert!(
        pretty.lines().count() > 50,
        "pretty!() did not lay the bindings out over multiple lines; it produced {} lines",
        pretty.lines().count()
    );
    let first_line = pretty.lines().next().unwrap_or_default();
    assert!(
        first_line.starts_with("// ") && first_line.contains("@generated"),
        "pretty!() displaced the @generated marker; the file starts: {first_line}"
    );
    assert!(
        pretty == generate(true)?,
        "pretty!() output differs between two runs over the same input"
    );
    Ok(())
}

/// The marker must not smuggle a timestamp (or anything else which varies run
/// to run) into the output: content-addressed build systems rebuild everything
/// downstream of a generated file whose bytes changed, even if only a comment
/// moved.
#[test]
fn test_gen_rs_is_reproducible() -> Result<(), Box<dyn std::error::Error>> {
    let read_generated_rs = || -> Result<String, Box<dyn std::error::Error>> {
        let tmp_dir = tempdir()?;
        base_test(&tmp_dir, &RsGenMode::Single, |_| {})?;
        Ok(std::fs::read_to_string(
            tmp_dir.path().join("autocxx-ffi-default-gen.rs"),
        )?)
    };
    assert_eq!(read_generated_rs()?, read_generated_rs()?);
    Ok(())
}

#[test]
fn test_gen_preprocess() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let prepro_path = tmp_dir.path().join("preprocessed.h");
    base_test(&tmp_dir, &RsGenMode::Single, |cmd| {
        cmd.env("AUTOCXX_PREPROCESS", prepro_path.to_str().unwrap());
    })?;
    assert_contentful(&tmp_dir, "preprocessed.h");
    // Check that a random thing from one of the headers in
    // `ALL_KNOWN_SYSTEM_HEADERS` is included.
    assert!(std::fs::read_to_string(prepro_path)?.contains("integer_sequence"));
    Ok(())
}

#[test]
fn test_gen_repro() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let repro_path = tmp_dir.path().join("repro.json");
    base_test(&tmp_dir, &RsGenMode::Single, |cmd| {
        cmd.env("AUTOCXX_REPRO_CASE", repro_path.to_str().unwrap());
    })?;
    assert_contentful(&tmp_dir, "repro.json");
    // Check that a random thing from one of the headers in
    // `ALL_KNOWN_SYSTEM_HEADERS` is included.
    assert!(std::fs::read_to_string(repro_path)?.contains("integer_sequence"));
    Ok(())
}

/// Runs `autocxx-gen` over a header and a Rust file from `tests/data`, and
/// answers what it printed and whether it succeeded.
fn run_gen_over_fixture(
    header_name: &str,
    header: &str,
    rust: &str,
) -> Result<(bool, String), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let demo_code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&demo_code_dir).unwrap();
    write_to_file(&demo_code_dir, header_name, header.as_bytes());
    write_to_file(&demo_code_dir, "main.rs", rust.as_bytes());
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("--inc")
        .arg(demo_code_dir.to_str().unwrap())
        .arg("--outdir")
        .arg(tmp_dir.path().to_str().unwrap())
        .arg("--gen-cpp")
        .arg("--gen-rs-include")
        .arg(demo_code_dir.join("main.rs"));
    let output = cmd.output()?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    eprintln!("Cmd stderr: {stderr}");
    Ok((output.status.success(), stderr))
}

/// A C++ class called `String` used to collide with cxx's reserved vocabulary
/// and get the whole bridge refused - the bug reported upstream as
/// google/autocxx#1371. The bridge now renames it, so this is an end-to-end
/// check that the command generates bindings for such a class at all.
#[test]
fn test_class_named_after_cxx_vocabulary_generates() -> Result<(), Box<dyn std::error::Error>> {
    let (success, stderr) =
        run_gen_over_fixture("cxx_vocabulary.h", CXX_VOCABULARY_H, CXX_VOCABULARY_RS)?;
    assert!(success, "autocxx-gen failed: {stderr}");
    Ok(())
}

/// cxx can still refuse a bridge we generate: the `extern "Rust"` half is
/// named by the user's own Rust type, which we are not free to rename, and
/// cxx applies `check_reserved_name` to it. We must say so rather than
/// panicking with a backtrace.
#[test]
fn test_reports_cxx_rejection_without_panicking() -> Result<(), Box<dyn std::error::Error>> {
    let (success, stderr) = run_gen_over_fixture(
        "reserved_rust_type.h",
        RESERVED_RUST_TYPE_H,
        RESERVED_RUST_TYPE_RS,
    )?;
    assert!(!success, "autocxx-gen unexpectedly succeeded");
    assert!(
        !stderr.contains("panicked at"),
        "autocxx-gen panicked instead of reporting an error"
    );
    assert!(
        stderr.contains("cxx couldn't handle our generated bindings"),
        "autocxx-gen didn't explain why it failed"
    );
    Ok(())
}

#[test]
fn test_reports_bad_generate_exact_without_panicking() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let demo_code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&demo_code_dir).unwrap();
    write_to_file(&demo_code_dir, "input.h", b"inline void foo() {}\n");
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("--inc")
        .arg(demo_code_dir.to_str().unwrap())
        .arg("--outdir")
        .arg(tmp_dir.path().to_str().unwrap())
        .arg("--gen-cpp")
        .arg("--generate-exact")
        .arg("nope")
        .arg(demo_code_dir.join("input.h"));
    let output = cmd.output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!("Cmd stderr: {stderr}");
    assert!(
        !output.status.success(),
        "autocxx-gen unexpectedly succeeded"
    );
    assert!(
        !stderr.contains("panicked at"),
        "autocxx-gen panicked instead of reporting an error"
    );
    assert!(
        stderr.contains("--generate-exact requires a number"),
        "autocxx-gen didn't explain why it failed"
    );
    Ok(())
}

fn write_to_file(dir: &Path, filename: &str, content: &[u8]) {
    let path = dir.join(filename);
    let mut f = File::create(path).expect("Unable to create file");
    f.write_all(content).expect("Unable to write file");
}

fn assert_contentful(outdir: &TempDir, fname: &str) {
    let p = outdir.path().join(fname);
    assert!(p.exists(), "File {} didn't exist", p.to_string_lossy());
    assert!(
        p.metadata().unwrap().len() > BLANK.len().try_into().unwrap(),
        "File {fname} is empty"
    );
}

fn assert_not_contentful(outdir: &TempDir, fname: &str) {
    let p = outdir.path().join(fname);
    assert!(p.exists(), "File {} didn't exist", p.to_string_lossy());
    assert!(
        p.metadata().unwrap().len() <= BLANK.len().try_into().unwrap(),
        "File {} is not empty; it contains {}",
        fname,
        std::fs::read_to_string(&p).unwrap_or_default()
    );
}

fn assert_contains(outdir: &TempDir, fname: &str, pattern: &str) {
    let p = outdir.path().join(fname);
    let content = std::fs::read_to_string(p).expect(fname);
    eprintln!("content = {content}");
    assert!(content.contains(pattern));
}

/// The `.rs` file autocxx-gen parsed is a dependency of everything it wrote,
/// alongside the headers the preprocessor opened. A depfile which names only
/// the headers describes a rule which an edit to `include_cpp!` leaves stale
/// while the build system believes it is up to date.
#[test]
fn test_depfile_names_the_rust_input() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let depfile = tmp_dir.path().join("test.d");
    base_test(&tmp_dir, &RsGenMode::Single, |cmd| {
        cmd.arg("--depfile").arg(&depfile);
    })?;
    let contents = std::fs::read_to_string(&depfile)?;
    assert!(
        contents.contains("demo/main.rs"),
        "the parsed .rs input is not a dependency; depfile reads:\n{contents}"
    );
    assert!(
        contents.contains("demo/input.h"),
        "the parsed header is not a dependency; depfile reads:\n{contents}"
    );
    Ok(())
}

/// The default output filename, which every `include_cpp!` without a `name!`
/// computes.
static DEFAULT_GEN_RS: &str = "autocxx-ffi-default-gen.rs";

/// Runs `autocxx-gen --gen-rs-include` over the named inputs in a directory
/// prepared by the caller, so a test can run it twice over the same output
/// directory.
fn run_gen_over_inputs(
    outdir: &Path,
    code_dir: &Path,
    inputs: &[&str],
) -> Result<(bool, String), Box<dyn std::error::Error>> {
    let mut cmd = Command::cargo_bin("autocxx-gen")?;
    cmd.arg("--inc")
        .arg(code_dir.to_str().unwrap())
        .arg("--outdir")
        .arg(outdir.to_str().unwrap())
        .arg("--gen-rs-include");
    for input in inputs {
        cmd.arg(code_dir.join(input));
    }
    let output = cmd.output()?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    eprintln!("Cmd stderr: {stderr}");
    Ok((output.status.success(), stderr))
}

/// miette word-wraps a diagnostic into a bordered box, so a filename in one
/// arrives split across two lines with a border character between the halves.
/// Take the wrapping back out before matching. Which character draws that
/// border depends on whether miette decides the terminal takes unicode, so
/// both spellings go.
fn unwrapped(stderr: &str) -> String {
    stderr
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '│' && *c != '|')
        .collect()
}

/// Writes the two unnamed-block inputs and the header they share.
fn write_collision_fixture(tmp_dir: &TempDir) -> std::path::PathBuf {
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir).unwrap();
    write_to_file(&code_dir, "input.h", INPUT_H.as_bytes());
    write_to_file(&code_dir, "first.rs", UNNAMED_DOMATH_RS.as_bytes());
    write_to_file(&code_dir, "second.rs", UNNAMED_GOAT_RS.as_bytes());
    code_dir
}

/// Two input files whose `include_cpp!` blocks are both unnamed compute the
/// same output filename. The engine's same-file check cannot see this: it
/// compares the blocks within one parsed file, and these are in two.
///
/// The collision has to be caught before anything is written, because the
/// writer skips a file whose contents are already on disk: on a rebuild the
/// first block's output matched, so only the second block wrote, and the
/// second block's bindings took the first block's filename with a successful
/// exit. The first file's `include_cpp!` then includes the second's bindings.
#[test]
fn test_colliding_output_names_are_diagnosed_on_rebuild() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(success, "generating the first input alone failed: {stderr}");
    let after_first_run = std::fs::read_to_string(tmp_dir.path().join(DEFAULT_GEN_RS))?;
    assert!(
        after_first_run.contains("DoMath"),
        "the first input's bindings were not written"
    );

    let (success, stderr) =
        run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs", "second.rs"])?;
    let after_second_run = std::fs::read_to_string(tmp_dir.path().join(DEFAULT_GEN_RS))?;
    assert!(
        !success,
        "two inputs wrote the same filename and it was not reported"
    );
    assert_eq!(
        after_second_run, after_first_run,
        "the refused run replaced the first input's bindings"
    );
    let reported = unwrapped(&stderr);
    assert!(
        reported.contains("first.rs") && reported.contains("second.rs"),
        "the collision was reported without naming both inputs: {stderr}"
    );
    Ok(())
}

/// The same collision on an empty output directory, which was always reported,
/// but only after the second block had already truncated the first block's
/// file: a build which stopped on the error had corrupted output to clean up.
/// Nothing may be written by a run which refuses.
#[test]
fn test_colliding_output_names_leave_no_output() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);

    let (success, stderr) =
        run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs", "second.rs"])?;
    assert!(
        !success,
        "two inputs wrote the same filename and it was not reported"
    );
    assert!(
        !stderr.contains("panicked at"),
        "autocxx-gen panicked instead of reporting an error"
    );
    // Not merely that it failed: a parse or libclang error would satisfy that
    // and prove nothing about the collision.
    let reported = unwrapped(&stderr);
    assert!(
        reported.contains(DEFAULT_GEN_RS)
            && reported.contains("first.rs")
            && reported.contains("second.rs")
            && reported.contains(&unwrapped("would have conflicting contents")),
        "the run failed for some reason other than the collision: {stderr}"
    );
    assert!(
        !tmp_dir.path().join(DEFAULT_GEN_RS).exists(),
        "the refused run left output behind"
    );
    Ok(())
}

/// The other side of the same coin: re-running over an unchanged input must
/// stay a success, and must leave the file's timestamp alone. Build systems
/// downstream of this one rebuild on that timestamp.
#[test]
fn test_unchanged_rerun_leaves_the_output_alone() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(success, "the first run failed: {stderr}");
    let path = tmp_dir.path().join(DEFAULT_GEN_RS);
    // Filesystem timestamps are coarse enough that a rewrite in the same tick
    // would read back unchanged, so the first write is dated to a time no
    // second run could produce. The value is read back rather than assumed,
    // since the filesystem rounds it.
    let backdated =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&path)?
        .set_times(std::fs::FileTimes::new().set_modified(backdated))?;
    let first_written = std::fs::metadata(&path)?.modified()?;
    let first_content = std::fs::read_to_string(&path)?;

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(
        success,
        "re-running over an unchanged input failed: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&path)?,
        first_content,
        "the re-run changed the output"
    );
    assert_eq!(
        std::fs::metadata(&path)?.modified()?,
        first_written,
        "the re-run rewrote an unchanged output"
    );
    Ok(())
}

/// Outputs are written through a temp file renamed into place, and a temp file
/// is created readable only by its owner. Whoever compiles the generated code
/// need not be whoever generated it, so a fresh output has to keep the mode the
/// caller's umask would have given it - and a rebuild has to keep the mode the
/// file already has, rather than handing back one the caller had narrowed.
#[cfg(unix)]
#[test]
fn test_output_permissions_survive_the_rename() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);
    let path = tmp_dir.path().join(DEFAULT_GEN_RS);

    // What this umask lets an ordinary create produce here, which is what the
    // outputs used to get; asserting a fixed mode instead would only say what
    // the umask running the tests happens to be.
    let probe = tmp_dir.path().join("umask-probe");
    File::create(&probe)?;
    let created_by_umask = std::fs::metadata(&probe)?.permissions().mode() & 0o777;

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(success, "the first run failed: {stderr}");
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        created_by_umask,
        "a freshly generated file did not get the mode the umask allows"
    );

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    // The other input writes the same filename with different contents, so this
    // run really does replace the file.
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["second.rs"])?;
    assert!(success, "the second run failed: {stderr}");
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        0o600,
        "rewriting the file widened the mode it had been given"
    );

    // The other direction, which only holds if the mode is restored after the
    // umask has had its say: a bit the umask strips has to survive a rewrite.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664))?;
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(success, "the third run failed: {stderr}");
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        0o664,
        "rewriting the file dropped mode bits the umask would have stripped"
    );
    Ok(())
}

/// An output name which is a symlink was written through, so a build which
/// publishes its generated files that way kept working. A rename replaces the
/// link instead, unless the link is followed first.
#[cfg(unix)]
#[test]
fn test_a_symlinked_output_is_written_through() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);
    let target_dir = tmp_dir.path().join("published");
    std::fs::create_dir(&target_dir)?;
    let target = target_dir.join("bindings.rs");
    File::create(&target)?;
    let link = tmp_dir.path().join(DEFAULT_GEN_RS);
    std::os::unix::fs::symlink(&target, &link)?;

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(
        success,
        "generating over a symlinked output failed: {stderr}"
    );
    assert!(
        std::fs::symlink_metadata(&link)?.file_type().is_symlink(),
        "the generated file replaced the symlink"
    );
    assert!(
        std::fs::read_to_string(&target)?.contains("DoMath"),
        "the symlink's target was left as it was"
    );
    Ok(())
}

/// A symlinked output whose target does not exist yet: `File::create` made the
/// target through the link, and `canonicalize` refuses a link that leads
/// nowhere, so the link has to be walked by hand for the rename to land on the
/// same file the old code did.
#[cfg(unix)]
#[test]
fn test_a_symlink_to_an_absent_file_is_created_through() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = write_collision_fixture(&tmp_dir);
    let target_dir = tmp_dir.path().join("published");
    std::fs::create_dir(&target_dir)?;
    let target = target_dir.join("bindings.rs");
    let link = tmp_dir.path().join(DEFAULT_GEN_RS);
    std::os::unix::fs::symlink(&target, &link)?;

    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs"])?;
    assert!(
        success,
        "generating over a dangling symlink failed: {stderr}"
    );
    assert!(
        std::fs::symlink_metadata(&link)?.file_type().is_symlink(),
        "the generated file replaced the symlink"
    );
    assert!(
        std::fs::read_to_string(&target)?.contains("DoMath"),
        "the symlink's target was not created"
    );
    Ok(())
}

/// Two outputs whose names differ but which reach one file - here through a
/// symlink, on a filesystem which ignores case through the case alone. The
/// names alone cannot tell, so the check is made against what each name
/// resolves to, and made before the shared file is overwritten.
#[cfg(unix)]
#[test]
fn test_output_names_which_reach_one_file_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "input.h", INPUT_H.as_bytes());
    write_to_file(&code_dir, "alpha.rs", NAMED_ALPHA_RS.as_bytes());
    write_to_file(&code_dir, "beta.rs", NAMED_BETA_RS.as_bytes());

    let alpha = tmp_dir.path().join("autocxx-alpha-gen.rs");
    File::create(&alpha)?;
    std::os::unix::fs::symlink(&alpha, tmp_dir.path().join("autocxx-beta-gen.rs"))?;

    let (success, stderr) =
        run_gen_over_inputs(tmp_dir.path(), &code_dir, &["alpha.rs", "beta.rs"])?;
    assert!(
        !success,
        "two output names reaching one file was not reported"
    );
    let reported = unwrapped(&stderr);
    assert!(
        reported.contains("autocxx-alpha-gen.rs") && reported.contains("autocxx-beta-gen.rs"),
        "the clash was reported without naming both outputs: {stderr}"
    );
    Ok(())
}

/// A class, a `concrete!` name and std types, which two blocks below bind in
/// various ways.
static SHARED_TYPES_H: &str = "#pragma once
#include <string>
#include <vector>
namespace ns {
class Foo {
public:
    Foo() : x(0) {}
    int x;
};
}
template <typename T> struct Wrap { T v; };
inline int use_foo(const ns::Foo& f) { return f.x; }
inline int use_wrap(const Wrap<int>& w) { return w.v; }
inline std::string give_s() { return \"s\"; }
inline std::vector<int> give_v() { return std::vector<int>(); }
";

/// The class generated in one block and reached only through `use_foo` in the
/// other, which generates it too; the same `concrete!` in both.
static SHARED_IN_TWO_BLOCKS_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"shared.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"ns::Foo\")
        concrete!(\"Wrap<int>\", WrapInt)
        generate!(\"give_s\")
        generate!(\"give_v\")
    }
}
fn main() {}
";

static SHARED_IN_TWO_BLOCKS_SECOND_RS: &str = "
mod b {
    autocxx::include_cpp! {
        #include \"shared.h\"
        name!(fb)
        safety!(unsafe_ffi)
        generate!(\"use_foo\")
        concrete!(\"Wrap<int>\", WrapInt)
        generate!(\"use_wrap\")
        generate!(\"give_s\")
        generate!(\"give_v\")
    }
}
";

/// The same two blocks, the second importing what the first generates.
static SHARED_BY_IMPORT_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"shared.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"ns::Foo\")
        concrete!(\"Wrap<int>\", WrapInt)
        generate!(\"give_s\")
        generate!(\"give_v\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"shared.h\"
        name!(fb)
        safety!(unsafe_ffi)
        extern_cpp_type!(\"ns::Foo\", crate::a::fa::ns::Foo)
        extern_cpp_opaque_type!(\"Wrap<int>\", crate::a::fa::WrapInt)
        generate!(\"use_foo\")
        generate!(\"use_wrap\")
        generate!(\"give_s\")
        generate!(\"give_v\")
    }
}
fn main() {}
";

/// The lines of `stderr` which are autocxx's warnings about shared support.
fn shared_support_warnings(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("warning: autocxx: C++ type "))
        .collect()
}

/// Whether `stderr` holds `expected`, however miette wrapped it.
fn reports(stderr: &str, expected: &str) -> bool {
    unwrapped(stderr).contains(&unwrapped(expected))
}

/// A type two blocks each generate, across two input files, is refused, with
/// one error per type naming the import which avoids it; nothing is written.
#[test]
fn test_type_generated_in_two_blocks_is_named() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "shared.h", SHARED_TYPES_H.as_bytes());
    write_to_file(&code_dir, "first.rs", SHARED_IN_TWO_BLOCKS_RS.as_bytes());
    write_to_file(
        &code_dir,
        "second.rs",
        SHARED_IN_TWO_BLOCKS_SECOND_RS.as_bytes(),
    );
    let (success, stderr) =
        run_gen_over_inputs(tmp_dir.path(), &code_dir, &["first.rs", "second.rs"])?;
    assert!(!success, "{stderr}");
    let first = code_dir.join("first.rs").display().to_string();
    let second = code_dir.join("second.rs").display().to_string();
    for expected in [
        format!("autocxx: C++ type Wrap<int> is generated by include_cpp! blocks fa (mod a in {first}) and fb (mod b in {second}), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"Wrap<int>\", <module of {first}>::a::fa::WrapInt); see \"In several include_cpp! blocks\" in the autocxx book."),
        format!("autocxx: C++ type ns::Foo is generated by include_cpp! blocks fa (mod a in {first}) and fb (mod b in {second}), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_type!(\"ns::Foo\", <module of {first}>::a::fa::ns::Foo); see \"Structuring a large codebase\" in the autocxx book."),
    ] {
        assert!(reports(&stderr, &expected), "{expected} is not in {stderr}");
    }
    assert!(shared_support_warnings(&stderr).is_empty(), "{stderr}");
    assert!(
        !tmp_dir.path().join("autocxx-fa-gen.rs").exists(),
        "bindings were written for a refused run"
    );
    Ok(())
}

/// Types imported with `extern_cpp_type!` and `extern_cpp_opaque_type!`, and
/// std types cxx supports itself, are not warned about.
#[test]
fn test_type_shared_by_import_is_not_warned_about() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "shared.h", SHARED_TYPES_H.as_bytes());
    write_to_file(&code_dir, "main.rs", SHARED_BY_IMPORT_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(success, "{stderr}");
    assert!(shared_support_warnings(&stderr).is_empty(), "{stderr}");
    Ok(())
}

/// Abstract classes in a namespace and a nested one, which the bridge
/// declares `type T;`.
static ABSTRACT_IN_NAMESPACES_H: &str = "#pragma once
namespace ns {
class Base {
public:
    virtual ~Base() {}
    virtual int f() const = 0;
};
namespace inner {
class Deep {
public:
    virtual ~Deep() {}
    virtual int g() const = 0;
};
}
}
";

static ABSTRACT_IN_TWO_BLOCKS_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"abstract.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"ns::Base\")
        generate!(\"ns::inner::Deep\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"abstract.h\"
        name!(fb)
        safety!(unsafe_ffi)
        generate!(\"ns::Base\")
        generate!(\"ns::inner::Deep\")
    }
}
fn main() {}
";

/// The import an abstract class's error gives names it by the namespace
/// mods its block exports it in.
#[test]
fn test_abstract_class_in_two_blocks_is_named_by_its_path() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "abstract.h", ABSTRACT_IN_NAMESPACES_H.as_bytes());
    write_to_file(&code_dir, "main.rs", ABSTRACT_IN_TWO_BLOCKS_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(!success, "{stderr}");
    let main = code_dir.join("main.rs").display().to_string();
    for expected in [
        format!("autocxx: C++ type ns::Base is generated by include_cpp! blocks fa (mod a in {main}) and fb (mod b in {main}), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"ns::Base\", <module of {main}>::a::fa::ns::Base); see \"In several include_cpp! blocks\" in the autocxx book."),
        format!("autocxx: C++ type ns::inner::Deep is generated by include_cpp! blocks fa (mod a in {main}) and fb (mod b in {main}), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and import it into fb with extern_cpp_opaque_type!(\"ns::inner::Deep\", <module of {main}>::a::fa::ns::inner::Deep); see \"In several include_cpp! blocks\" in the autocxx book."),
    ] {
        assert!(reports(&stderr, &expected), "{expected} is not in {stderr}");
    }
    Ok(())
}

/// A class one block generates, which a map and a holder in two more blocks
/// hold: generated there too, with its support, and named in a warning which
/// does not stop the run.
static HELD_IN_OTHER_BLOCKS_H: &str = "#pragma once
#include <map>
#include <memory>
struct V { int n; };
inline std::unique_ptr<std::map<int, V>> filled() { return std::unique_ptr<std::map<int, V>>(new std::map<int, V>()); }
inline std::unique_ptr<V> make_v(int n) { return std::unique_ptr<V>(new V{n}); }
inline std::shared_ptr<const V> shared_v() { return std::make_shared<const V>(V{1}); }
";

static HELD_IN_OTHER_BLOCKS_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"held.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"make_v\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"held.h\"
        name!(fb)
        safety!(unsafe_ffi)
        generate!(\"filled\")
    }
}
mod c {
    autocxx::include_cpp! {
        #include \"held.h\"
        name!(fc)
        safety!(unsafe_ffi)
        generate!(\"shared_v\")
    }
}
fn main() {}
";

#[test]
fn test_class_only_held_in_other_blocks_is_warned_about() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "held.h", HELD_IN_OTHER_BLOCKS_H.as_bytes());
    write_to_file(&code_dir, "main.rs", HELD_IN_OTHER_BLOCKS_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(success, "{stderr}");
    let main = code_dir.join("main.rs").display().to_string();
    assert_eq!(
        shared_support_warnings(&stderr),
        [format!("warning: autocxx: C++ type V is generated by include_cpp! blocks fa (mod a in {main}), fb (mod b in {main}) and fc (mod c in {main}), which each define its cxx smart-pointer support; GNU ld, lld and the MSVC linker reject the duplicate symbols. Keep it in fa and import it into the others with extern_cpp_type!(\"V\", <path to fa>::V); see \"Structuring a large codebase\" in the autocxx book.")]
    );
    Ok(())
}

/// A class the bridge declares under another name, `String` being cxx's,
/// which a holder in a second block holds.
static RENAMED_AND_HELD_H: &str = "#pragma once
#include <memory>
namespace ns { struct String { int n; }; }
namespace other { struct String { int m; }; }
inline std::shared_ptr<const ns::String> held() { return std::make_shared<const ns::String>(ns::String{1}); }
";

static RENAMED_AND_HELD_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"renamed.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"ns::String\")
        generate!(\"other::String\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"renamed.h\"
        name!(fb)
        safety!(unsafe_ffi)
        generate!(\"held\")
    }
}
fn main() {}
";

/// What a holder holds is known by the name the bridge gives it.
#[test]
fn test_renamed_class_only_held_in_another_block_is_warned_about(
) -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "renamed.h", RENAMED_AND_HELD_H.as_bytes());
    write_to_file(&code_dir, "main.rs", RENAMED_AND_HELD_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(success, "{stderr}");
    let warnings = shared_support_warnings(&stderr);
    assert_eq!(warnings.len(), 1, "{stderr}");
    assert!(
        warnings[0].starts_with(
            "warning: autocxx: C++ type ns::String is generated by include_cpp! blocks fa ("
        ),
        "{stderr}"
    );
    Ok(())
}

/// A free function and a member function, each of which autocxx binds with
/// no wrapper of its own, in two blocks.
static FUNCTIONS_H: &str = "#pragma once
namespace ns {
struct Foo { Foo() : x(1) {} int x; int get() const { return x; } };
inline int add(int a, int b) { return a + b; }
}
";

static FUNCTIONS_IN_TWO_BLOCKS_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"functions.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"ns::Foo\")
        generate!(\"ns::add\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"functions.h\"
        name!(fb)
        safety!(unsafe_ffi)
        exclude_impls!()
        generate!(\"ns::Foo\")
        generate!(\"ns::add\")
    }
}
fn main() {}
";

/// cxx names the C++ half of each after its namespace, class and name only,
/// so two bridges define one symbol: refused, with the class's import as the
/// remedy for its member function.
#[test]
fn test_function_bound_in_two_blocks_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "functions.h", FUNCTIONS_H.as_bytes());
    write_to_file(&code_dir, "main.rs", FUNCTIONS_IN_TWO_BLOCKS_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(!success, "{stderr}");
    let main = code_dir.join("main.rs").display().to_string();
    for expected in [
        format!("autocxx: C++ function ns::add is bound by include_cpp! blocks fa (mod a in {main}) and fb (mod b in {main}), which each define the C++ function cxx calls it through under one symbol name; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate it in fa only and call it through that block's bindings; see \"One type or function in several blocks\" in the autocxx book."),
        format!("autocxx: C++ member function ns::Foo::get is bound by include_cpp! blocks fa (mod a in {main}) and fb (mod b in {main}), which each define the C++ function cxx calls it through under one symbol name; GNU ld, lld and the MSVC linker reject the duplicate symbols. Generate ns::Foo in fa only and import it into fb with extern_cpp_type!(\"ns::Foo\", <module of {main}>::a::fa::ns::Foo); see \"One type or function in several blocks\" in the autocxx book."),
    ] {
        assert!(reports(&stderr, &expected), "{expected} is not in {stderr}");
    }
    Ok(())
}

/// What two blocks may each bind: one instantiation by value, by reference
/// and in holders, unnamed; an `iterable!` of one instantiation; functions
/// autocxx wraps; and a class a map holds in a block under `exclude_impls!()`.
static SHAREABLE_H: &str = "#pragma once
#include <cstdint>
#include <list>
#include <map>
#include <memory>
#include <set>
#include <string>
struct Item { int32_t v; };
template <class T> struct Wrapped { T t; };
using IntSet = std::set<int>;
inline std::list<int> list_of() { return {1}; }
inline uint32_t list_size(const std::list<int>& l) { return static_cast<uint32_t>(l.size()); }
inline std::unique_ptr<const Wrapped<int>> wrapped() { return std::unique_ptr<const Wrapped<int>>(new Wrapped<int>{1}); }
inline std::shared_ptr<const Wrapped<int>> shared_wrapped() { return std::make_shared<const Wrapped<int>>(Wrapped<int>{2}); }
inline Wrapped<int> wrapped_value() { return Wrapped<int>{3}; }
inline const IntSet* set_a() { static const IntSet s{1}; return &s; }
inline const IntSet* set_b() { static const IntSet s{2}; return &s; }
inline const IntSet* set_c() { static const IntSet s{3}; return &s; }
inline std::string name() { return \"n\"; }
inline std::unique_ptr<std::map<int, Item>> items() { return std::unique_ptr<std::map<int, Item>>(new std::map<int, Item>()); }
inline std::unique_ptr<Item> make_item() { return std::unique_ptr<Item>(new Item{1}); }
";

static SHAREABLE_IN_TWO_BLOCKS_RS: &str = "
mod a {
    autocxx::include_cpp! {
        #include \"shareable.h\"
        name!(fa)
        safety!(unsafe_ffi)
        generate!(\"list_of\")
        generate!(\"list_size\")
        generate!(\"wrapped\")
        generate!(\"shared_wrapped\")
        generate!(\"wrapped_value\")
        generate!(\"set_a\")
        iterable!(\"IntSet\")
        generate!(\"name\")
        generate!(\"make_item\")
    }
}
mod b {
    autocxx::include_cpp! {
        #include \"shareable.h\"
        name!(fb)
        safety!(unsafe_ffi)
        exclude_impls!()
        generate!(\"list_of\")
        generate!(\"wrapped\")
        generate!(\"shared_wrapped\")
        generate!(\"set_b\")
        iterable!(\"IntSet\")
        generate!(\"name\")
        generate!(\"items\")
    }
}
mod c {
    autocxx::include_cpp! {
        #include \"shareable.h\"
        name!(fc)
        safety!(unsafe_ffi)
        generate!(\"list_of\")
        generate!(\"wrapped\")
        generate!(\"wrapped_value\")
        generate!(\"set_c\")
        iterable!(\"IntSet\")
        generate!(\"name\")
    }
}
fn main() {}
";

#[test]
fn test_shapes_two_blocks_may_share_are_not_reported() -> Result<(), Box<dyn std::error::Error>> {
    let tmp_dir = tempdir()?;
    let code_dir = tmp_dir.path().join("demo");
    std::fs::create_dir(&code_dir)?;
    write_to_file(&code_dir, "shareable.h", SHAREABLE_H.as_bytes());
    write_to_file(&code_dir, "main.rs", SHAREABLE_IN_TWO_BLOCKS_RS.as_bytes());
    let (success, stderr) = run_gen_over_inputs(tmp_dir.path(), &code_dir, &["main.rs"])?;
    assert!(success, "{stderr}");
    assert!(!stderr.contains("autocxx: C++ "), "{stderr}");
    Ok(())
}
