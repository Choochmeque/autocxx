// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::path::PathBuf;
use std::time::Duration;

use crate::model::TranslationUnit;

/// Where the executable's path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutableSource {
    /// The path the caller passed.
    Caller,
    /// The environment variable [`crate::EXECUTABLE_ENV`].
    Environment,
}

impl ExecutableSource {
    const fn describe(self) -> &'static str {
        match self {
            Self::Caller => "the caller",
            Self::Environment => crate::EXECUTABLE_ENV,
        }
    }
}

fn ended(code: Option<i32>) -> String {
    code.map_or_else(
        || String::from("was killed by a signal"),
        |c| format!("exited with code {c}"),
    )
}

/// Why the extractor refused a request without parsing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The request was not one the extractor understands.
    BadRequest,
    /// The request spoke another protocol.
    ProtocolMismatch,
    /// The input header does not exist.
    InputNotFound,
    /// The parse ran but produced no AST.
    NoAst,
    /// The translation unit kept changing while facts were read, so no
    /// consistent graph exists.
    UnstableState,
}

/// Everything that can go wrong between building a request and holding a
/// validated graph.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Neither the caller nor [`crate::EXECUTABLE_ENV`] named an executable.
    #[error(
        "no autocxx-clang executable: pass its path or set {}",
        crate::EXECUTABLE_ENV
    )]
    NoExecutable,
    /// The named executable does not exist.
    #[error("{} (named by {}) does not exist", path.display(), named_by.describe())]
    ExecutableNotFound {
        path: PathBuf,
        named_by: ExecutableSource,
    },
    /// The executable exists but could not be started.
    #[error("cannot start {}: {error}", path.display())]
    Spawn {
        path: PathBuf,
        #[source]
        error: std::io::Error,
    },
    /// The request cannot be sent: a path that is not UTF-8, which the
    /// protocol cannot carry.
    #[error("the request cannot be sent: {0}")]
    InvalidRequest(String),
    /// Talking to the running extractor failed.
    #[error("cannot talk to the extractor: {0}")]
    Io(#[source] std::io::Error),
    /// The extractor did not finish in time and was killed.
    #[error("the extractor did not finish in {0:?}")]
    Timeout(Duration),
    /// The extractor died, or exited with a code the protocol does not use.
    #[error("the extractor {}: {stderr}", ended(*code))]
    Crashed {
        /// `None` when a signal ended it.
        code: Option<i32>,
        stderr: String,
    },
    /// The output is not a response of this protocol.
    #[error("the extractor's response is malformed: {reason}")]
    MalformedResponse { reason: String, stderr: String },
    /// The extractor speaks another protocol.
    #[error("the extractor speaks protocol {found}, this crate {expected}")]
    ProtocolMismatch { expected: u32, found: u32 },
    /// A response that refers to rows that do not exist, or whose rows
    /// form a cycle.
    #[error("invalid graph: {reason}")]
    InvalidGraph { reason: String },
    /// The compiler driver rejected the arguments. Each line is one
    /// diagnostic, `file:line:col: level: message` where a location exists.
    #[error("the compiler driver failed:\n{}", .0.join("\n"))]
    Driver(Vec<String>),
    /// The parse stopped at a fatal error, such as a missing header. No
    /// facts are reported after one.
    #[error("the parse stopped at a fatal error:\n{}", .0.join("\n"))]
    Fatal(Vec<String>),
    /// The extractor refused the request.
    #[error("the extractor refused the request ({refusal:?}): {message}")]
    Refused { refusal: Refusal, message: String },
    /// Selectors that matched nothing, each with the extractor's reason.
    #[error("selectors matched nothing: {}", selectors.join("; "))]
    UnmatchedSelectors {
        selectors: Vec<String>,
        unit: Box<TranslationUnit>,
    },
    /// Clang reported errors in the headers. The graph is attached; ask for
    /// it with `allow_partial` to receive it as a result instead.
    #[error("Clang reported errors; {} declarations are unreliable", .0.invalid_decls().len())]
    Partial(Box<TranslationUnit>),
}
