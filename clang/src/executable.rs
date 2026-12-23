// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::convert;
use crate::error::{Error, ExecutableSource};
use crate::model::ToolInfo;
use crate::process;
use crate::wire;

/// The environment variable naming the extractor when the caller names none.
pub const EXECUTABLE_ENV: &str = "AUTOCXX_CLANG_PATH";

/// An extractor executable that existed when it was located.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable {
    path: PathBuf,
    source: ExecutableSource,
}

impl Executable {
    /// The caller's path when there is one, otherwise the path in
    /// [`EXECUTABLE_ENV`]. Nothing else is searched.
    ///
    /// # Errors
    ///
    /// [`Error::NoExecutable`] when neither names one, or
    /// [`Error::ExecutableNotFound`] when the named file does not exist.
    pub fn locate(path: Option<&Path>) -> Result<Self, Error> {
        if let Some(path) = path {
            return Self::checked(path.to_path_buf(), ExecutableSource::Caller);
        }
        Self::from_env(std::env::var_os(EXECUTABLE_ENV))
    }

    /// The executable named by a value of [`EXECUTABLE_ENV`]. An empty
    /// value names none.
    ///
    /// # Errors
    ///
    /// As [`Self::locate`].
    pub fn from_env(value: Option<OsString>) -> Result<Self, Error> {
        match value {
            Some(v) if !v.is_empty() => {
                Self::checked(PathBuf::from(v), ExecutableSource::Environment)
            }
            _ => Err(Error::NoExecutable),
        }
    }

    fn checked(path: PathBuf, source: ExecutableSource) -> Result<Self, Error> {
        if path.is_file() {
            Ok(Self { path, source })
        } else {
            Err(Error::ExecutableNotFound {
                path,
                named_by: source,
            })
        }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn source(&self) -> ExecutableSource {
        self.source
    }

    /// The error for an executable that went away after it was located.
    pub(crate) fn not_found(&self) -> Error {
        Error::ExecutableNotFound {
            path: self.path.clone(),
            named_by: self.source,
        }
    }

    /// Asks the executable which protocol and versions it has.
    ///
    /// # Errors
    ///
    /// Any error of running it, [`Error::ProtocolMismatch`] for another
    /// protocol and [`Error::MalformedResponse`] for anything that is not an
    /// answer.
    pub fn version(&self, timeout: Duration) -> Result<ToolInfo, Error> {
        let out = process::run(self, &["version"], Vec::new(), timeout)?;
        if out.status.code() != Some(0) {
            return Err(Error::Crashed {
                code: out.status.code(),
                stderr: out.stderr,
            });
        }
        let probe: wire::ProtocolProbe =
            serde_json::from_slice(&out.stdout).map_err(|e| Error::MalformedResponse {
                reason: e.to_string(),
                stderr: out.stderr.clone(),
            })?;
        if probe.protocol != wire::PROTOCOL {
            return Err(Error::ProtocolMismatch {
                expected: wire::PROTOCOL,
                found: probe.protocol,
            });
        }
        let v: wire::Version =
            serde_json::from_slice(&out.stdout).map_err(|e| Error::MalformedResponse {
                reason: e.to_string(),
                stderr: out.stderr,
            })?;
        Ok(convert::tool(v.tool, v.protocol))
    }
}
