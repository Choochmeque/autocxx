// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What to parse and what to report, and the run that answers it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::convert::{self, Tables};
use crate::error::{Error, Refusal};
use crate::executable::Executable;
use crate::model::{DependencyMode, Diagnostic, Files, SelectorStatus, Timing, TranslationUnit};
use crate::process::{self, Output};
use crate::wire::{self, ErrorCode, Status};

/// Exit code of an answered request, complete or partial.
const EXIT_ANSWERED: i32 = 0;
/// Exit code of a refused request or a failed parse.
const EXIT_REFUSED: i32 = 2;
/// The line on stderr that carries timing.
const TIMING_PREFIX: &str = "autocxx-clang-timing ";

/// Which declarations the graph holds beyond the selected ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Closure {
    /// What the selection uses. Records from system headers that nothing
    /// selected are references: name, layout and traits.
    #[default]
    Selected,
    /// Everything reachable from the selection in full detail.
    Reachable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Input {
    Path(PathBuf),
    Contents { name: String, contents: String },
}

/// One extraction request: the header, the Clang arguments and what to
/// report about them.
///
/// The extractor parses exactly this: no argument is added except
/// `-fsyntax-only`, `-x c++`, `-fno-delayed-template-parsing`, a default
/// `-std=c++17` when no standard is given and the resource directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    input: Input,
    working_dir: Option<PathBuf>,
    files: Vec<(String, String)>,
    args: Vec<String>,
    select: Vec<String>,
    instantiate: Vec<String>,
    constants: Vec<String>,
    closure: Closure,
    dependencies: DependencyMode,
    resource_dir: Option<PathBuf>,
    timing: bool,
    allow_partial: bool,
    allow_unmatched: bool,
    protocol: u64,
}

impl Request {
    fn new(input: Input) -> Self {
        Self {
            input,
            working_dir: None,
            files: Vec::new(),
            args: Vec::new(),
            select: Vec::new(),
            instantiate: Vec::new(),
            constants: Vec::new(),
            closure: Closure::default(),
            dependencies: DependencyMode::default(),
            resource_dir: None,
            timing: false,
            allow_partial: false,
            allow_unmatched: false,
            protocol: u64::from(wire::PROTOCOL),
        }
    }

    /// A header on disk.
    #[must_use]
    pub fn header(path: impl Into<PathBuf>) -> Self {
        Self::new(Input::Path(path.into()))
    }

    /// A header given as text, named `name` for includes and diagnostics.
    /// Relative includes resolve from that name's directory.
    #[must_use]
    pub fn header_contents(name: impl Into<String>, contents: impl Into<String>) -> Self {
        Self::new(Input::Contents {
            name: name.into(),
            contents: contents.into(),
        })
    }

    /// Another file the parse sees in memory, in front of the disk.
    #[must_use]
    pub fn file(mut self, name: impl Into<String>, contents: impl Into<String>) -> Self {
        self.files.push((name.into(), contents.into()));
        self
    }

    /// The directory relative paths start from. The extractor's own when
    /// not given.
    #[must_use]
    pub fn working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    /// One Clang argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Clang arguments, in order.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// A qualified name to report in full. A name with template arguments
    /// is instantiated first.
    #[must_use]
    pub fn select(mut self, name: impl Into<String>) -> Self {
        self.select.push(name.into());
        self
    }

    /// A type to complete before facts are read, such as a specialization
    /// the header never instantiates.
    #[must_use]
    pub fn instantiate(mut self, spelling: impl Into<String>) -> Self {
        self.instantiate.push(spelling.into());
        self
    }

    /// A variable or macro to evaluate.
    #[must_use]
    pub fn constant(mut self, name: impl Into<String>) -> Self {
        self.constants.push(name.into());
        self
    }

    #[must_use]
    pub const fn closure(mut self, closure: Closure) -> Self {
        self.closure = closure;
        self
    }

    /// What to report about the files the parse read. Paths by default.
    #[must_use]
    pub const fn dependencies(mut self, mode: DependencyMode) -> Self {
        self.dependencies = mode;
        self
    }

    /// Clang's builtin headers. The extractor finds its own when not given.
    #[must_use]
    pub fn resource_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.resource_dir = Some(dir.into());
        self
    }

    /// Reports the extractor's own timing, outside the deterministic body.
    #[must_use]
    pub const fn timing(mut self, on: bool) -> Self {
        self.timing = on;
        self
    }

    /// Returns a graph from a parse with errors instead of
    /// [`Error::Partial`].
    #[must_use]
    pub const fn allow_partial(mut self) -> Self {
        self.allow_partial = true;
        self
    }

    /// Returns a graph when a selector matched nothing instead of
    /// [`Error::UnmatchedSelectors`].
    #[must_use]
    pub const fn allow_unmatched(mut self) -> Self {
        self.allow_unmatched = true;
        self
    }

    /// Sends another protocol number, to test the extractor's refusal.
    #[doc(hidden)]
    #[must_use]
    pub const fn protocol_for_testing(mut self, protocol: u64) -> Self {
        self.protocol = protocol;
        self
    }

    fn to_json(&self) -> Result<Vec<u8>, Error> {
        let working_dir = self.working_dir.as_deref().map(path_str).transpose()?;
        let resource_dir = self.resource_dir.as_deref().map(path_str).transpose()?;
        let input = match &self.input {
            Input::Path(p) => wire::Input::Path { path: path_str(p)? },
            Input::Contents { name, contents } => wire::Input::Memory { name, contents },
        };
        let request = wire::Request {
            protocol: self.protocol,
            working_dir,
            input,
            files: self
                .files
                .iter()
                .map(|(name, contents)| wire::VirtualFile { name, contents })
                .collect(),
            args: &self.args,
            select: &self.select,
            instantiate: &self.instantiate,
            constants: &self.constants,
            closure: match self.closure {
                Closure::Selected => "selected",
                Closure::Reachable => "reachable",
            },
            dependencies: match self.dependencies {
                DependencyMode::None => "none",
                DependencyMode::Paths => "paths",
                DependencyMode::IncludeEdges => "include_edges",
            },
            timing: self.timing,
            resource_dir,
        };
        serde_json::to_vec(&request).map_err(|e| Error::InvalidRequest(e.to_string()))
    }
}

/// The protocol carries paths as UTF-8.
fn path_str(p: &Path) -> Result<&str, Error> {
    p.to_str()
        .ok_or_else(|| Error::InvalidRequest(format!("{} is not UTF-8", p.display())))
}

/// An extractor and how long one run may take.
#[derive(Debug, Clone)]
pub struct Clang {
    exe: Executable,
    timeout: Duration,
}

impl Clang {
    /// Two minutes: far beyond any measured parse.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

    #[must_use]
    pub const fn new(exe: Executable) -> Self {
        Self {
            exe,
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }

    /// The extractor is killed after this long.
    #[must_use]
    pub const fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub const fn executable(&self) -> &Executable {
        &self.exe
    }

    /// Runs one request and validates the whole graph before returning it.
    ///
    /// # Errors
    ///
    /// A distinct [`Error`] for each failure: the executable missing, a
    /// timeout, a crash, output that is not a response, another protocol,
    /// a graph with dangling ids, a driver error, a fatal parse error, a
    /// refusal, unmatched selectors or a partial parse not allowed.
    pub fn extract(&self, request: &Request) -> Result<TranslationUnit, Error> {
        decode(&self.run(request)?, request)
    }

    /// The response exactly as the extractor wrote it, for comparing runs
    /// byte for byte.
    ///
    /// # Errors
    ///
    /// The errors of running the extractor, and [`Error::Crashed`] for an
    /// exit code the protocol does not use.
    pub fn response_bytes(&self, request: &Request) -> Result<Vec<u8>, Error> {
        let out = self.run(request)?;
        answered_code(&out)?;
        Ok(out.stdout)
    }

    fn run(&self, request: &Request) -> Result<Output, Error> {
        process::run(&self.exe, &[], request.to_json()?, self.timeout)
    }
}

fn answered_code(out: &Output) -> Result<i32, Error> {
    match out.status.code() {
        Some(c @ (EXIT_ANSWERED | EXIT_REFUSED)) => Ok(c),
        code => Err(Error::Crashed {
            code,
            stderr: out.stderr.clone(),
        }),
    }
}

fn malformed(reason: impl Into<String>, stderr: &str) -> Error {
    Error::MalformedResponse {
        reason: reason.into(),
        stderr: stderr.to_owned(),
    }
}

/// The response in `stdout`, read strictly.
fn parse(stdout: &[u8], stderr: &str) -> Result<wire::Response, Error> {
    // The protocol first: a newer response may not parse as this one.
    let probe: wire::ProtocolProbe =
        serde_json::from_slice(stdout).map_err(|e| malformed(e.to_string(), stderr))?;
    if probe.protocol != wire::PROTOCOL {
        return Err(Error::ProtocolMismatch {
            expected: wire::PROTOCOL,
            found: probe.protocol,
        });
    }
    serde_json::from_slice(stdout).map_err(|e| malformed(e.to_string(), stderr))
}

impl TranslationUnit {
    /// The graph in a saved response, the bytes
    /// [`Clang::response_bytes`] returned. It is read and checked as
    /// [`Clang::extract`] reads the extractor's output, except for what a
    /// saved response does not carry: the exit code, the timing on stderr
    /// and the request's permissions. A partial parse or unmatched
    /// selectors come back as the response reports them.
    ///
    /// # Errors
    ///
    /// [`Error::MalformedResponse`], [`Error::ProtocolMismatch`] and
    /// [`Error::InvalidGraph`] as for a live run, and the refusal a
    /// refused response reports.
    pub fn from_response(bytes: &[u8]) -> Result<Self, Error> {
        let response = parse(bytes, "")?;
        if response.status == Status::Error {
            return Err(refusal(response, ""));
        }
        graph(response, None, "")
    }
}

/// From the extractor's output to a graph, or to the error it reports.
fn decode(out: &Output, request: &Request) -> Result<TranslationUnit, Error> {
    let code = answered_code(out)?;
    let response = parse(&out.stdout, &out.stderr)?;
    let refused = response.status == Status::Error;
    if refused != (code == EXIT_REFUSED) {
        return Err(malformed(
            format!("exit code {code} does not match the response status"),
            &out.stderr,
        ));
    }
    if refused {
        return Err(refusal(response, &out.stderr));
    }
    let timing = if request.timing {
        Some(timing(&out.stderr)?)
    } else {
        None
    };
    let unit = graph(response, timing, &out.stderr)?;
    policy(unit, request)
}

/// The error a refused response reports.
fn refusal(response: wire::Response, stderr: &str) -> Error {
    let Some(first) = response.errors.first() else {
        return malformed("an error response names no error", stderr);
    };
    let message = first.message.clone();
    let refusal = match first.code {
        ErrorCode::DriverError | ErrorCode::FatalError => {
            let t = Tables::files_only(response.files.entries.len(), response.files.prefixes.len());
            let lines = match (
                convert::files(response.files, t),
                convert::diagnostics(response.diagnostics, t),
            ) {
                (Ok(files), Ok(diagnostics)) => error_lines(&diagnostics, &files),
                (Err(e), _) | (_, Err(e)) => return e,
            };
            return if first.code == ErrorCode::DriverError {
                Error::Driver(lines)
            } else {
                Error::Fatal(lines)
            };
        }
        ErrorCode::BadRequest => Refusal::BadRequest,
        ErrorCode::ProtocolMismatch => Refusal::ProtocolMismatch,
        ErrorCode::InputNotFound => Refusal::InputNotFound,
        ErrorCode::NoAst => Refusal::NoAst,
        ErrorCode::UnstableState => Refusal::UnstableState,
        ErrorCode::ClangErrors => {
            return malformed("an error response reports a partial parse", stderr);
        }
    };
    Error::Refused { refusal, message }
}

fn error_lines(diagnostics: &[Diagnostic], files: &Files) -> Vec<String> {
    diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.render(files))
        .collect()
}

/// Timing is the one non-deterministic output, so it travels on stderr.
fn timing(stderr: &str) -> Result<Timing, Error> {
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix(TIMING_PREFIX))
        .ok_or_else(|| malformed("timing was requested and not reported", stderr))?;
    let t: wire::Timing =
        serde_json::from_str(line).map_err(|e| malformed(e.to_string(), stderr))?;
    Ok(Timing {
        parse: Duration::from_micros(t.parse),
        extract: Duration::from_micros(t.extract),
        serialize: Duration::from_micros(t.serialize),
        total: Duration::from_micros(t.total),
    })
}

fn graph(
    r: wire::Response,
    timing: Option<Timing>,
    stderr: &str,
) -> Result<TranslationUnit, Error> {
    let t = Tables::of(&r);
    let status = match r.status {
        Status::Ok => crate::model::ParseStatus::Ok,
        Status::Partial => crate::model::ParseStatus::Partial,
        Status::Error => return Err(malformed("an error response carries a graph", stderr)),
    };
    let target = r
        .target
        .ok_or_else(|| malformed("an answered response names no target", stderr))?;
    let decls = convert::decls(r.decls, t)?;
    let overload_sets = convert::overload_sets(r.overload_sets, t)?;
    convert::check_overload_sets(&decls, &overload_sets)?;
    convert::check_records(&decls)?;
    Ok(TranslationUnit {
        status,
        tool: convert::tool(r.tool, r.protocol),
        target: convert::target(target),
        files: convert::files(r.files, t)?,
        dependencies: convert::dependencies(r.dependencies, t)?,
        selectors: convert::selectors(r.selectors, t)?,
        instantiations: convert::instantiations(r.instantiations, t)?,
        constants: convert::constants(r.constants, t)?,
        macros: convert::macros(r.macros, t)?,
        overload_sets,
        invalid_decls: r
            .invalid_decls
            .iter()
            .map(|&d| t.decl(d))
            .collect::<Result<_, _>>()?,
        diagnostics: convert::diagnostics(r.diagnostics, t)?,
        sema: convert::sema(&r.sema),
        decls,
        types: convert::types(r.types, t)?,
        timing,
    })
}

fn policy(unit: TranslationUnit, request: &Request) -> Result<TranslationUnit, Error> {
    let unmatched: Vec<String> = unit
        .selectors()
        .iter()
        .filter(|s| s.status == SelectorStatus::Unmatched)
        .map(|s| {
            let why = s
                .reason
                .as_ref()
                .map(|r| format!(": {r}"))
                .unwrap_or_default();
            format!("{}{why}", s.selector)
        })
        .collect();
    if !unmatched.is_empty() && !request.allow_unmatched {
        return Err(Error::UnmatchedSelectors {
            selectors: unmatched,
            unit: Box::new(unit),
        });
    }
    if unit.status() == crate::model::ParseStatus::Partial && !request.allow_partial {
        return Err(Error::Partial(Box::new(unit)));
    }
    Ok(unit)
}
