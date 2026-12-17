// Copyright 2022 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{
    ffi::OsStr,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

/// Type which knows how to write a .d file. All outputs depend on all
/// dependencies.
pub struct Depfile {
    file: File,
    outputs: Vec<PathBuf>,
    dependencies: Vec<PathBuf>,
    depfile_dir: PathBuf,
}

impl Depfile {
    pub(crate) fn new(depfile: &Path) -> std::io::Result<Self> {
        let file = File::create(depfile)?;
        let dir = depfile.parent().unwrap_or_else(|| Path::new(""));
        Ok(Self {
            file,
            outputs: Vec::new(),
            dependencies: Vec::new(),
            depfile_dir: absolutize(if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            }),
        })
    }

    pub(crate) fn add_dependency(&mut self, dependency: &Path) {
        self.dependencies.push(dependency.to_path_buf());
    }

    pub(crate) fn add_output(&mut self, output: &Path) {
        self.outputs.push(output.to_path_buf());
    }

    pub(crate) fn write(&mut self) -> std::io::Result<()> {
        let dependency_list = self
            .dependencies
            .iter()
            .map(|dependency| self.relativize(dependency).and_then(|p| escape(&p)))
            .collect::<std::io::Result<Vec<_>>>()?
            .join(" \\\n  ");
        let outputs = self
            .outputs
            .iter()
            .map(|output| self.relativize(output).and_then(|p| escape(&p)))
            .collect::<std::io::Result<Vec<_>>>()?;
        for output in outputs {
            self.file
                .write_all(format!("{output}: {dependency_list}\n\n").as_bytes())?;
        }
        Ok(())
    }

    /// Return a string giving a relative path from the depfile.
    ///
    /// Every path is made absolute first. The paths reaching here come from
    /// two places with two conventions - the preprocessor reports headers
    /// absolute, while an input `.rs` is named on the command line however
    /// the caller pleased - and a depfile whose entries are relative to two
    /// different directories names files which are not the ones read.
    ///
    /// A depfile is text, so a path with no UTF-8 spelling is an error.
    fn relativize(&self, path: &Path) -> std::io::Result<String> {
        let original = path;
        let path = absolutize(path);
        let utf8 = |s: &OsStr| {
            s.to_str().map(str::to_owned).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "Cannot write the depfile: '{}' is not valid UTF-8",
                        original.display()
                    ),
                )
            })
        };
        // Only within one root does diff_paths have a relative path to give.
        // Asked across two Windows drives it does not say so: it returns
        // components which rebuild an absolute path, and the join below would
        // splice that into the parent-directory hops it also returned.
        let relative = (path.components().next() == self.depfile_dir.components().next())
            .then(|| pathdiff::diff_paths(&path, &self.depfile_dir))
            .flatten();
        match relative {
            // A .d file is Make syntax, where backslash is the escape
            // character, so Windows separators would produce a file no
            // consumer parses back to these paths. Forward slashes are
            // understood by make and ninja on every platform, Windows
            // included, so the depfile speaks them regardless of what the OS
            // calls its own.
            Some(relative) => Ok(relative
                .components()
                .map(|c| utf8(c.as_os_str()))
                .collect::<std::io::Result<Vec<_>>>()?
                .join("/")),
            // Make and ninja both take an ordinary absolute dependency, so a
            // path with no relative form is written whole rather than the
            // depfile being abandoned. Its root, and on Windows its drive
            // prefix, is not something the component join could put back
            // together. A Windows extended-length prefix would survive into
            // the depfile as `//?/C:/...`, which is better than the panic this
            // replaces without being a spelling every consumer parses.
            // On Windows only: elsewhere a backslash is part of a file name.
            None if cfg!(windows) => Ok(utf8(path.as_os_str())?.replace('\\', "/")),
            None => utf8(path.as_os_str()),
        }
    }
}

/// Spells `path` as one word of a depfile, as GCC's `-MD` does: a space is
/// preceded by a backslash and the backslashes before it are doubled, `#` is
/// preceded by a backslash and `$` is doubled.
fn escape(path: &str) -> std::io::Result<String> {
    let mut escaped = String::with_capacity(path.len());
    let mut backslashes = 0;
    for c in path.chars() {
        match c {
            '\\' => {
                backslashes += 1;
                continue;
            }
            '\n' | '\r' | '\t' => return Err(unspellable(path, "contains a line break or a tab")),
            ' ' => escaped.extend(std::iter::repeat_n('\\', 2 * backslashes + 1)),
            '#' => escaped.extend(std::iter::repeat_n('\\', backslashes + 1)),
            '$' => {
                escaped.extend(std::iter::repeat_n('\\', backslashes));
                escaped.push('$');
            }
            _ => escaped.extend(std::iter::repeat_n('\\', backslashes)),
        }
        backslashes = 0;
        escaped.push(c);
    }
    // Make reads one before the separating space as escaping it, and one
    // before the line's end as itself: no spelling suits both.
    if backslashes > 0 {
        return Err(unspellable(path, "ends with a backslash"));
    }
    Ok(escaped)
}

fn unspellable(path: &str, why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("Cannot write the depfile: '{path}' {why}"),
    )
}

/// Lexically: a depfile records the paths a build read, not what they point at
/// today, and resolving symlinks would name files the build never opened.
fn absolutize(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::{fs::File, io::Read, path::Path};

    use tempfile::tempdir;

    use super::Depfile;

    #[test]
    fn test_simple_depfile() {
        let tmp_dir = tempdir().unwrap();
        let f = tmp_dir.path().join("depfile.d");
        let mut df = Depfile::new(&f).unwrap();
        df.add_output(&tmp_dir.path().join("a/b"));
        df.add_dependency(&tmp_dir.path().join("c/d"));
        df.add_dependency(&tmp_dir.path().join("e/f"));
        df.write().unwrap();

        let mut f = File::open(&f).unwrap();
        let mut contents = String::new();
        f.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "a/b: c/d \\\n  e/f\n\n");
    }

    #[test]
    fn test_multiple_outputs() {
        let tmp_dir = tempdir().unwrap();
        let f = tmp_dir.path().join("depfile.d");
        let mut df = Depfile::new(&f).unwrap();
        df.add_output(&tmp_dir.path().join("a/b"));
        df.add_output(&tmp_dir.path().join("z"));
        df.add_dependency(&tmp_dir.path().join("c/d"));
        df.add_dependency(&tmp_dir.path().join("e/f"));
        df.write().unwrap();

        let mut f = File::open(&f).unwrap();
        let mut contents = String::new();
        f.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "a/b: c/d \\\n  e/f\n\nz: c/d \\\n  e/f\n\n");
    }

    /// `--outdir` takes any path the OS accepts, but a depfile is text: a
    /// path it cannot spell is an error from `write`, not a panic.
    #[cfg(unix)]
    #[test]
    fn test_non_utf8_output_is_an_error() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let tmp_dir = tempdir().unwrap();
        let f = tmp_dir.path().join("depfile.d");
        let mut df = Depfile::new(&f).unwrap();
        df.add_output(
            &tmp_dir
                .path()
                .join(OsStr::from_bytes(b"out\xff"))
                .join("gen0.cc"),
        );
        df.add_dependency(&tmp_dir.path().join("c/d"));
        let err = df.write().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("gen0.cc"), "{err}");
    }

    /// The two conventions the callers use - the preprocessor's absolute
    /// header paths, and an input `.rs` named on the command line relative to
    /// the working directory - describe the same file the same way, and
    /// neither brings the run down. `--depfile` is normally given absolute
    /// while an input is named relatively, so the two really do meet here.
    #[test]
    fn test_dependency_bases_agree() {
        let tmp_dir = tempdir().unwrap();
        let f = tmp_dir.path().join("depfile.d");
        let mut df = Depfile::new(&f).unwrap();
        df.add_output(&tmp_dir.path().join("a/b"));
        df.add_dependency(Path::new("src/main.rs"));
        df.add_dependency(&std::env::current_dir().unwrap().join("src/main.rs"));
        df.write().unwrap();

        let mut f = File::open(&f).unwrap();
        let mut contents = String::new();
        f.read_to_string(&mut contents).unwrap();
        let (named_relatively, named_absolutely) = contents
            .trim_end()
            .split_once(" \\\n  ")
            .expect("both dependencies should be listed");
        assert_eq!(
            named_relatively.split_once(": ").unwrap().1,
            named_absolutely
        );
    }

    fn written(output: &str, dependency: &str) -> std::io::Result<String> {
        let tmp_dir = tempdir().expect("a temporary directory");
        let f = tmp_dir.path().join("depfile.d");
        let mut df = Depfile::new(&f)?;
        df.add_output(&tmp_dir.path().join(output));
        df.add_dependency(&tmp_dir.path().join(dependency));
        df.write()?;
        let mut contents = String::new();
        File::open(&f)?.read_to_string(&mut contents)?;
        Ok(contents)
    }

    /// Make and Ninja split words at spaces, start a comment at `#` and
    /// expand `$`.
    #[test]
    fn test_special_characters_are_escaped() {
        assert_eq!(
            written("out dir/gen#0.cc", "My Headers/$x.h").expect("a depfile"),
            "out\\ dir/gen\\#0.cc: My\\ Headers/$$x.h\n\n"
        );
    }

    /// A backslash run before a space is doubled, so it stays literal; one
    /// before `#` is kept as it is, as GCC writes it.
    #[cfg(unix)]
    #[test]
    fn test_backslashes_before_escapes_stay_literal() {
        assert_eq!(
            written("a\\ b", "c\\#d").expect("a depfile"),
            "a\\\\\\ b: c\\\\#d\n\n"
        );
    }

    /// A backslash run before `$` or before any other character is kept as
    /// it is.
    #[cfg(unix)]
    #[test]
    fn test_other_backslashes_stay_as_they_are() {
        assert_eq!(
            written("a\\b", "c\\$d").expect("a depfile"),
            "a\\b: c\\$$d\n\n"
        );
    }

    /// A trailing backslash reads differently before a space and at the end
    /// of a line.
    #[cfg(unix)]
    #[test]
    fn test_trailing_backslash_is_an_error() {
        let err = written("out", "c\\").expect_err("an unspellable path");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    /// Neither Make nor Ninja can spell a newline, carriage return or tab in
    /// a path.
    #[test]
    fn test_unwritable_characters_are_an_error() {
        for name in ["a\nb", "a\rb", "a\tb"] {
            let err = written("out", name).expect_err("an unspellable path");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }
}
