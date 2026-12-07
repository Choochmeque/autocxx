// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use proc_macro2::TokenStream;
use quote::quote;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    path::{Path, PathBuf},
};
use thiserror::Error;

use crate::{multi_bindings::MultiBindings, multi_bindings::MultiBindingsErr, IncludeCpp};

/// The strategy used to generate, and to find generated, files.
///
/// As standard, these are based off the `OUT_DIR` set by Cargo, but our code
/// can't assume it can read `OUT_DIR` as it may be running in the rust-analyzer
/// proc macro server where it's not available. We need to give provision for
/// custom locations and we need our code generator build script to be able to
/// pass locations through to the proc macro by env vars.
///
/// On the whole this class concerns itself with directory names
/// and allows the actual file name to be determined elsewhere
/// (based on a hash of the contents of `include_cpp!`.) But
/// some types of build system need to know the precise file _name_
/// produced by the codegen phase and passed into the macro phase,
/// so we have some options for that. See `gen --help` for details.
pub enum FileLocationStrategy {
    Custom(PathBuf),
    FromAutocxxRsFile(PathBuf),
    FromAutocxxRs(PathBuf),
    FromOutDir(PathBuf),
    FromAutocxxRsJsonArchive(PathBuf),
    UnknownMaybeFromOutdir,
}

static BUILD_DIR_NAME: &str = "autocxx-build-dir";
static RS_DIR_NAME: &str = "rs";
static AUTOCXX_RS: &str = "AUTOCXX_RS";
static AUTOCXX_RS_FILE: &str = "AUTOCXX_RS_FILE";
static AUTOCXX_RS_JSON_ARCHIVE: &str = "AUTOCXX_RS_JSON_ARCHIVE";

/// Why the `include_cpp!` macro cannot find the bindings generated for its
/// block.
#[derive(Error, Debug)]
enum FindBindingsError {
    #[error("the generated Rust file {}, found through {variable}, has a path which is not valid UTF-8. include! takes its path as a string, so give the generated bindings a path which is valid UTF-8.", path.display())]
    NonUtf8Path {
        variable: &'static str,
        path: PathBuf,
    },
    #[error("the include_cpp! macro was asked to read its bindings from a custom generation directory. Only a build script uses one, so this is a bug in autocxx.")]
    CustomLocation,
    #[error("none of the paths listed in AUTOCXX_RS_JSON_ARCHIVE ({}) could be opened ({failures}). This may mean the codegen tool (autocxx_gen) was not run with --gen-rs-archive before building the Rust code, or that AUTOCXX_RS_JSON_ARCHIVE does not name the gen.rs.json it wrote.", paths.to_string_lossy())]
    ArchiveNotFound { paths: OsString, failures: String },
    #[error("{} is listed in AUTOCXX_RS_JSON_ARCHIVE but is not an archive of Rust bindings: {err}. It should be the gen.rs.json which the codegen tool (autocxx_gen) writes with --gen-rs-archive; run the tool again to rewrite it.", path.display())]
    ArchiveNotReadable {
        path: PathBuf,
        #[source]
        err: serde_json::Error,
    },
    #[error("no entry in the JSON archive {} is keyed for this include_cpp! block. The key is a hash of the block, so either the codegen tool (autocxx_gen) was not given this source file in the version being compiled now, or this is not the archive it wrote, or it and this macro come from autocxx versions which compute the key differently. Run the codegen tool on this source file again to bring the archive up to date.", path.display())]
    MissingBindings { path: PathBuf },
    #[error("the bindings filed under this include_cpp! block in the JSON archive {} are not valid Rust tokens. The codegen tool (autocxx_gen) did not write them as they are; run it again to rewrite the archive.", path.display())]
    BindingsNotParseable { path: PathBuf },
}

/// `path` as the string `include!` takes, found through the environment
/// variable `variable`.
fn utf8_path<'a>(variable: &'static str, path: &'a Path) -> Result<&'a str, FindBindingsError> {
    path.to_str().ok_or_else(|| FindBindingsError::NonUtf8Path {
        variable,
        path: path.to_path_buf(),
    })
}

impl FileLocationStrategy {
    #[must_use]
    pub fn new() -> Self {
        match std::env::var_os(AUTOCXX_RS_JSON_ARCHIVE) {
            Some(of) => Self::FromAutocxxRsJsonArchive(PathBuf::from(of)),
            None => match std::env::var_os(AUTOCXX_RS_FILE) {
                Some(of) => Self::FromAutocxxRsFile(PathBuf::from(of)),
                None => match std::env::var_os(AUTOCXX_RS) {
                    None => std::env::var_os("OUT_DIR")
                        .map_or(Self::UnknownMaybeFromOutdir, |od| {
                            Self::FromOutDir(PathBuf::from(od))
                        }),
                    Some(acrs) => Self::FromAutocxxRs(PathBuf::from(acrs)),
                },
            },
        }
    }

    #[must_use]
    pub fn new_custom(gen_dir: PathBuf) -> Self {
        Self::Custom(gen_dir)
    }

    /// Make a macro to include a given generated Rust file name.
    /// This can't simply be calculated from `get_rs_dir` because
    /// of limitations in rust-analyzer.
    ///
    /// Takes the whole [`IncludeCpp`] rather than its parts so that the name
    /// and the archive key cannot come from two different blocks.
    ///
    /// Where the bindings cannot be found, what is returned is a
    /// `compile_error!` saying why, located at the macro invocation: on a
    /// [`Self::Custom`] location, which only a build script uses; when the
    /// path of the generated file is not valid UTF-8; and, for a JSON
    /// archive, when none of the listed archives opens, it is not an archive
    /// or it holds no valid bindings for this block.
    #[must_use]
    pub fn make_include(&self, include_cpp: &IncludeCpp) -> TokenStream {
        self.find_bindings(include_cpp).unwrap_or_else(|err| {
            syn::Error::new(proc_macro2::Span::call_site(), err).into_compile_error()
        })
    }

    /// The tokens which include the bindings for `include_cpp`.
    fn find_bindings(&self, include_cpp: &IncludeCpp) -> Result<TokenStream, FindBindingsError> {
        let config = include_cpp.get_config();
        match self {
            Self::FromAutocxxRs(custom_dir) => {
                let fname = custom_dir.join(config.get_rs_filename());
                let fname = utf8_path(AUTOCXX_RS, &fname)?;
                Ok(quote! {
                    include!( #fname );
                })
            }
            Self::Custom(_) => Err(FindBindingsError::CustomLocation),
            Self::UnknownMaybeFromOutdir | Self::FromOutDir(_) => {
                let fname = config.get_rs_filename();
                let fname = format!("/{BUILD_DIR_NAME}/{RS_DIR_NAME}/{fname}");
                // rust-analyzer works better if we ask Rust to do the path
                // concatenation rather than doing it in proc-macro code.
                // proc-macro code does not itself have access to the value of
                // OUT_DIR, but if we put it into a macro like the below,
                // rust-analyzer can cope.
                Ok(quote! {
                    include!(concat!(env!("OUT_DIR"), #fname));
                })
            }
            Self::FromAutocxxRsFile(fname) => {
                let fname = utf8_path(AUTOCXX_RS_FILE, fname)?;
                Ok(quote! {
                    include!( #fname );
                })
            }
            Self::FromAutocxxRsJsonArchive(fnames) => {
                Self::bindings_from_archive(fnames.as_os_str(), include_cpp)
            }
        }
    }

    /// The bindings for `include_cpp` in the first archive listed in `fnames`
    /// which opens.
    fn bindings_from_archive(
        fnames: &OsStr,
        include_cpp: &IncludeCpp,
    ) -> Result<TokenStream, FindBindingsError> {
        // The first of the listed paths which opens is the archive; the rest
        // are not consulted, so a diagnostic about a missing entry has to name
        // this one and not the list.
        let mut failures = Vec::new();
        let mut opened = None;
        for path in std::env::split_paths(fnames) {
            match File::open(&path) {
                Ok(file) => {
                    opened = Some((path, file));
                    break;
                }
                Err(err) => failures.push(format!("{}: {err}", path.display())),
            }
        }
        let Some((path, archive)) = opened else {
            return Err(FindBindingsError::ArchiveNotFound {
                paths: fnames.to_os_string(),
                failures: failures.join("; "),
            });
        };
        let multi_bindings: MultiBindings = match serde_json::from_reader(archive) {
            Ok(multi_bindings) => multi_bindings,
            Err(err) => return Err(FindBindingsError::ArchiveNotReadable { path, err }),
        };
        multi_bindings
            .get(include_cpp.config_hash())
            .map_err(|err| match err {
                MultiBindingsErr::MissingBindings => FindBindingsError::MissingBindings { path },
                MultiBindingsErr::BindingsNotParseable => {
                    FindBindingsError::BindingsNotParseable { path }
                }
            })
    }

    fn get_gen_dir(&self, suffix: &str) -> PathBuf {
        let root = match self {
            Self::Custom(gen_dir) | Self::FromAutocxxRs(gen_dir) => gen_dir.clone(),
            Self::FromOutDir(out_dir) => out_dir.join(BUILD_DIR_NAME),
            Self::UnknownMaybeFromOutdir => {
                panic!("Could not determine OUT_DIR or AUTOCXX_RS dir")
            }
            Self::FromAutocxxRsFile(_) => {
                panic!("It's invalid to set AUTOCXX_RS_FILE during the codegen phase.")
            }
            Self::FromAutocxxRsJsonArchive(_) => {
                panic!("It's invalid to set AUTOCXX_RS_JSON_ARCHIVE during the codegen phase.")
            }
        };
        root.join(suffix)
    }

    /// Location to generate Rust files.
    #[must_use]
    pub fn get_rs_dir(&self) -> PathBuf {
        self.get_gen_dir(RS_DIR_NAME)
    }

    /// Location to generate C++ header files.
    #[must_use]
    pub fn get_include_dir(&self) -> PathBuf {
        self.get_gen_dir("include")
    }

    /// Location to generate C++ code.
    #[must_use]
    pub fn get_cxx_dir(&self) -> PathBuf {
        self.get_gen_dir("cxx")
    }

    /// From a build script, inform cargo how to set environment variables
    /// to make them available to the procedural macro.
    ///
    /// # Panics
    ///
    /// Panics if the path of the generated Rust directory is not valid UTF-8,
    /// or if it is relative and the current directory cannot be read.
    pub fn set_cargo_env_vars_for_build(&self) {
        if let Self::Custom(_) = self {
            println!(
                "cargo:rustc-env={}={}",
                AUTOCXX_RS,
                self.get_rs_dir_for_macro().to_str().unwrap()
            );
        }
    }

    /// The Rust generation directory in the form the procedural macro
    /// must receive it: absolute. A relative `custom_gendir` is
    /// interpreted relative to the build script's working directory
    /// (the package manifest directory, per cargo's contract), but the
    /// macro would pass a relative path into `include!`, which rustc
    /// resolves relative to the *source file containing the macro* —
    /// producing doubled paths like `src/src/...`. See
    /// google/autocxx#1499.
    fn get_rs_dir_for_macro(&self) -> PathBuf {
        Self::absolutize(self.get_rs_dir())
    }

    fn absolutize(path: PathBuf) -> PathBuf {
        if path.is_relative() {
            std::env::current_dir()
                .expect("could not determine current directory to absolutize custom_gendir")
                .join(path)
        } else {
            path
        }
    }
}

impl Default for FileLocationStrategy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::FileLocationStrategy;
    use std::path::PathBuf;

    fn rs_dir_for_macro(gendir: &str) -> PathBuf {
        FileLocationStrategy::Custom(PathBuf::from(gendir)).get_rs_dir_for_macro()
    }

    #[test]
    fn test_relative_gendir_becomes_absolute() {
        // google/autocxx#1499: a relative custom_gendir must reach the
        // macro as an absolute path, else include! resolves it
        // relative to the source file and doubles the prefix.
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            rs_dir_for_macro("src/subdirectory"),
            cwd.join("src/subdirectory").join("rs")
        );
        assert_eq!(rs_dir_for_macro("gen"), cwd.join("gen").join("rs"));
        assert_eq!(rs_dir_for_macro("./gen"), cwd.join("./gen").join("rs"));
        assert_eq!(
            rs_dir_for_macro("a/b/../c"),
            cwd.join("a/b/../c").join("rs")
        );
        assert_eq!(
            rs_dir_for_macro("dir with space"),
            cwd.join("dir with space").join("rs")
        );
    }

    #[test]
    fn test_absolute_gendir_unchanged() {
        let abs = if cfg!(windows) {
            "C:\\some\\gendir"
        } else {
            "/some/gendir"
        };
        assert_eq!(rs_dir_for_macro(abs), PathBuf::from(abs).join("rs"));
    }

    #[test]
    fn test_result_is_absolute() {
        assert!(rs_dir_for_macro("anything").is_absolute());
        assert!(rs_dir_for_macro("a/b/c").is_absolute());
    }
}

#[cfg(test)]
mod make_include_tests {
    use super::{FileLocationStrategy, FindBindingsError};
    use crate::{IncludeCpp, MultiBindings};
    use quote::quote;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    fn block() -> IncludeCpp {
        syn::parse_quote! { generate!("A") }
    }

    fn temp_dir() -> TempDir {
        tempfile::tempdir().expect("a temporary directory can be created")
    }

    fn write(path: &Path, contents: &str) {
        std::fs::write(path, contents).expect("the temporary file can be written");
    }

    fn from_archive(archive: PathBuf) -> Result<String, FindBindingsError> {
        FileLocationStrategy::FromAutocxxRsJsonArchive(archive)
            .find_bindings(&block())
            .map(|tokens| tokens.to_string())
    }

    #[test]
    fn archive_holding_the_block_gives_its_bindings() {
        let dir = temp_dir();
        let archive = dir.path().join("gen.rs.json");
        let mut bindings = MultiBindings::default();
        assert!(bindings
            .insert(block().config_hash(), quote! { mod ffi {} })
            .is_ok());
        write(
            &archive,
            &serde_json::to_string(&bindings).expect("an archive serializes"),
        );
        // The first listed path which opens is the archive.
        let listed = std::env::join_paths([dir.path().join("absent.json"), archive])
            .expect("the paths can be listed");
        let found = from_archive(PathBuf::from(listed)).map_err(|err| err.to_string());
        assert_eq!(found, Ok("mod ffi { }".to_string()));
    }

    #[test]
    fn missing_archive_is_reported_with_its_path() {
        let dir = temp_dir();
        let archive = dir.path().join("gen.rs.json");
        let err = from_archive(archive.clone()).expect_err("there is no archive to read");
        assert!(
            matches!(err, FindBindingsError::ArchiveNotFound { .. }),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&archive.display().to_string()),
            "{message}"
        );
        assert!(message.contains("--gen-rs-archive"), "{message}");
    }

    #[test]
    fn archive_which_is_not_json_is_reported_with_its_path() {
        let dir = temp_dir();
        let archive = dir.path().join("gen.rs.json");
        write(&archive, "not an archive");
        let err = from_archive(archive.clone()).expect_err("the archive is not JSON");
        assert!(
            matches!(err, FindBindingsError::ArchiveNotReadable { .. }),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&archive.display().to_string()),
            "{message}"
        );
        assert!(
            message.contains("is not an archive of Rust bindings"),
            "{message}"
        );
    }

    #[test]
    fn archive_without_the_block_explains_the_stale_key() {
        let dir = temp_dir();
        let archive = dir.path().join("gen.rs.json");
        write(&archive, "{}");
        let err = from_archive(archive.clone()).expect_err("the archive has no entry");
        assert!(
            matches!(err, FindBindingsError::MissingBindings { .. }),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&archive.display().to_string()),
            "{message}"
        );
        assert!(
            message.contains("The key is a hash of the block"),
            "{message}"
        );
    }

    #[test]
    fn archive_entry_which_is_not_rust_is_reported_with_its_path() {
        let dir = temp_dir();
        let archive = dir.path().join("gen.rs.json");
        // An unterminated string literal does not lex as Rust.
        write(
            &archive,
            &format!(r#"{{"{}": "\"unterminated"}}"#, block().config_hash().0),
        );
        let err = from_archive(archive.clone()).expect_err("the entry is not Rust");
        assert!(
            matches!(err, FindBindingsError::BindingsNotParseable { .. }),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&archive.display().to_string()),
            "{message}"
        );
        assert!(message.contains("not valid Rust tokens"), "{message}");
    }

    #[test]
    fn bindings_which_cannot_be_found_become_a_compile_error() {
        let dir = temp_dir();
        let output = FileLocationStrategy::FromAutocxxRsJsonArchive(dir.path().join("gen.rs.json"))
            .make_include(&block())
            .to_string();
        assert!(output.contains("compile_error"), "{output}");
        assert!(
            output.contains("none of the paths listed in AUTOCXX_RS_JSON_ARCHIVE"),
            "{output}"
        );
        // The path itself is escaped inside the string literal on Windows.
        assert!(output.contains("gen.rs.json"), "{output}");
    }

    #[test]
    fn custom_location_is_refused() {
        let err = FileLocationStrategy::Custom(PathBuf::from("gen"))
            .find_bindings(&block())
            .expect_err("the macro cannot read a custom location");
        assert!(matches!(err, FindBindingsError::CustomLocation), "{err:?}");
    }

    /// A path which is not valid UTF-8. Only Unix can build one from bytes.
    #[cfg(unix)]
    fn non_utf8_path() -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b"/autocxx-gen-\xff"))
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_rs_file_is_reported() {
        let err = FileLocationStrategy::FromAutocxxRsFile(non_utf8_path())
            .find_bindings(&block())
            .expect_err("include! cannot take the path");
        assert!(
            matches!(
                err,
                FindBindingsError::NonUtf8Path {
                    variable: "AUTOCXX_RS_FILE",
                    ..
                }
            ),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(message.contains("/autocxx-gen-\u{fffd}"), "{message}");
        assert!(message.contains("not valid UTF-8"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_rs_dir_is_reported() {
        let err = FileLocationStrategy::FromAutocxxRs(non_utf8_path())
            .find_bindings(&block())
            .expect_err("include! cannot take the path");
        assert!(
            matches!(
                err,
                FindBindingsError::NonUtf8Path {
                    variable: "AUTOCXX_RS",
                    ..
                }
            ),
            "{err:?}"
        );
    }
}
