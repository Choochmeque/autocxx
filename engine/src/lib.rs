//! The core of the `autocxx` engine, used by both the
//! `autocxx_macro` and also code generators (e.g. `autocxx_build`).
//! See [`IncludeCppEngine`] for general description of how this engine works.

// Copyright 2020 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

// `deny` rather than `forbid` so that `vendored_bindgen` can allow it back:
// bindgen calls libclang and is full of `unsafe`. Nothing autocxx writes may
// use it, which is what this is for, and `forbid` cannot be lifted per module.
#![doc(html_favicon_url = "https://autocxx.dev/apple-touch-icon.png")]
#![deny(unsafe_code)]
#![cfg_attr(feature = "nightly", feature(doc_cfg))]

// Declares `mod vendored_bindgen`, autocxx's copy of bindgen. The sources are a
// git submodule pinned at an upstream tag; `build.rs` applies
// `third_party/patches` to them and rewrites the result into a module. The
// patches add what autocxx needs and upstream does not report: C++ access
// specifiers, special members, virtualness, the original C++ spelling of a
// nested name, and markers on opaque types and references.
//
// The declaration is generated rather than written here because `#[path]` takes
// a string literal and nothing else, so `concat!(env!("OUT_DIR"), ..)` cannot
// be spelled at this end.
include!(concat!(env!("OUT_DIR"), "/vendored_bindgen_mount.rs"));

mod ast_discoverer;
mod attributes;
mod clang_target;
mod conversion;
mod cpp_operators;
mod cpp_standard;
mod cxxbridge;
mod known_types;
mod layout_rules;
mod minisyn;
mod output_generators;
mod parse_callbacks;
mod parse_file;
mod rust_pretty_printer;
mod shared_glue;
mod types;

#[cfg(any(test, feature = "build"))]
mod atomic_write;
#[cfg(any(test, feature = "build"))]
mod builder;
#[cfg(any(test, feature = "build"))]
mod cxx_version_parity;
#[cfg(any(test, feature = "build"))]
mod output_registry;

// Public because `Error::Bindgen` carries one and a caller matching on it has
// to be able to name the payload. `vendored_bindgen` is private, so autocxx
// re-exports the one type of bindgen's that reaches its own API.
pub use crate::vendored_bindgen::BindgenError;
use autocxx_parser::{ConfigHash, EnumStyle, IncludeCppConfig, UnsafePolicy};
use conversion::BridgeConverter;
use miette::{SourceOffset, SourceSpan};
use parse_callbacks::{AutocxxParseCallbacks, ParseCallbackResults, UnindexedParseCallbackResults};
use parse_file::CppBuildable;
use proc_macro2::TokenStream as TokenStream2;
use regex::Regex;
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::{fs::File, io::prelude::*, path::Path, process::Command};
use tempfile::NamedTempFile;
use types::through_anonymous_namespaces;

use quote::ToTokens;
use syn::Result as ParseResult;
use syn::{
    parse::{Parse, ParseStream},
    parse_quote, ItemMod, Macro,
};
use thiserror::Error;

use itertools::{join, Itertools};
use known_types::known_types;
use log::info;
use miette::Diagnostic;

use crate::vendored_bindgen as bindgen;

#[cfg(any(test, feature = "build"))]
pub use builder::{
    add_sanitizer_flags, Builder, BuilderBuild, BuilderContext, BuilderError, BuilderResult,
    BuilderSuccess,
};
pub use output_generators::{generate_rs_archive, generate_rs_single, RsOutput};
pub use parse_file::{parse_file, shared_glue, ParseError, ParsedFile};
pub use shared_glue::SharedGlue;

pub use cxx_gen::HEADER;

#[derive(Clone)]
/// Some C++ content which should be written to disk and built.
pub struct CppFilePair {
    /// Declarations to go into a header file.
    pub header: Vec<u8>,
    /// Implementations to go into a .cpp file.
    pub implementation: Option<Vec<u8>>,
    /// The name which should be used for the header file
    /// (important as it may be `#include`d elsewhere)
    pub header_name: String,
}

/// All generated C++ content which should be written to disk.
pub struct GeneratedCpp(pub Vec<CppFilePair>);

/// A [`syn::Error`] which also implements [`miette::Diagnostic`] so can be pretty-printed
/// to show the affected span of code.
#[derive(Error, Debug, Diagnostic)]
#[error("{err}")]
pub struct LocatedSynError {
    err: syn::Error,
    #[source_code]
    file: String,
    #[label("error here")]
    span: SourceSpan,
}

impl LocatedSynError {
    fn new(err: syn::Error, file: &str) -> Self {
        let span = proc_macro_span_to_miette_span(&err.span());
        Self {
            err,
            file: file.to_string(),
            span,
        }
    }
}

/// Errors which may occur in generating bindings for these C++
/// functions.
#[derive(Debug, Error, Diagnostic)]
pub enum Error {
    #[error("Bindgen was unable to generate the initial .rs bindings for this file. This may indicate a parsing problem with the C++ headers.")]
    Bindgen(BindgenError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    MacroParsing(LocatedSynError),
    #[error(transparent)]
    #[diagnostic(transparent)]
    BindingsParsing(LocatedSynError),
    #[error("no C++ include directory was provided.")]
    NoAutoCxxInc,
    #[error(transparent)]
    #[diagnostic(transparent)]
    Conversion(conversion::ConvertError),
    #[error("Using `unsafe_references_wrapped` requires the Rust nightly `arbitrary_self_types` feature")]
    WrappedReferencesButNoArbitrarySelfTypes,
    #[error("iterable!(\"{request}\") {problem} clang reported:\n{diagnostics}")]
    IterableProbe {
        request: String,
        problem: &'static str,
        diagnostics: String,
    },
    #[error("autocxx declares {names} in the header it parses to find what iterable! iterates, and the headers this include_cpp! block includes declare one of those names already. Rename that item in the header. clang reported:\n{diagnostics}")]
    IterableProbeNameTaken { names: String, diagnostics: String },
    #[error("concrete!(\"{text}\", {name}) is not a type C++ can name at global scope after the headers this include_cpp! block includes, which is where autocxx names it. Name the type as C++ spells it there, with its namespaces and any enclosing classes. clang reported:\n{diagnostics}")]
    ConcreteProbe {
        text: String,
        name: String,
        diagnostics: String,
    },
    #[error("{directive} is not a type C++ can name at global scope after the headers this include_cpp! block includes, which is where autocxx names it. Name the type as C++ spells it there, with its namespaces and any enclosing classes. clang reported:\n{diagnostics}")]
    ImportProbe {
        directive: String,
        diagnostics: String,
    },
    #[error("autocxx declares {names} in the header it parses to find what each concrete! or extern_cpp_type! directive names, and the headers this include_cpp! block includes declare one of those names already. Rename that item in the header. clang reported:\n{diagnostics}")]
    ConcreteProbeNameTaken { names: String, diagnostics: String },
}

/// Why a file `AUTOCXX_PREPROCESS` or `AUTOCXX_REPRO_CASE` names was not
/// written.
#[derive(Debug, Error)]
enum DiagnosticOutputError {
    #[error("could not produce the contents of {}, the file {variable} names: {err}", path.display())]
    Produce {
        variable: &'static str,
        path: PathBuf,
        #[source]
        err: std::io::Error,
    },
    #[error("could not write {}, the file {variable} names: {err}", path.display())]
    Write {
        variable: &'static str,
        path: PathBuf,
        #[source]
        err: std::io::Error,
    },
}

/// Names a file to write the preprocessed header to.
const AUTOCXX_PREPROCESS: &str = "AUTOCXX_PREPROCESS";

/// Names a file to write a reproduction case to.
#[cfg(feature = "reproduction_case")]
const AUTOCXX_REPRO_CASE: &str = "AUTOCXX_REPRO_CASE";

/// The name bindgen is given for the header it parses, which clang reports
/// errors in.
const PARSED_HEADER: &str = "example.hpp";

/// The least stack generation runs with. syn and cxx-gen parse nested template
/// types recursively: unoptimised, as build scripts are by default, a header
/// using a few standard containers takes about 1.2 MiB, more than a Windows
/// build script's 1 MiB main thread. Linux and macOS give that thread 8 MiB.
const GENERATION_RED_ZONE: usize = 8 * 1024 * 1024;

/// The stack generation switches to when less than [`GENERATION_RED_ZONE`] is
/// left.
const GENERATION_STACK: usize = 2 * GENERATION_RED_ZONE;

/// Runs `f` on this thread with at least [`GENERATION_RED_ZONE`] of stack,
/// so that nothing it touches has to be `Send`. A panic in `f` resumes on the
/// caller's stack.
pub(crate) fn on_generation_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(GENERATION_RED_ZONE, GENERATION_STACK, f)
}

/// The `iterable!` request clang refused, where an error it reported sits on
/// the probe autocxx appended for one, starting on line `probe_line`.
fn iterable_probe_failure(
    err: &BindgenError,
    probe_line: usize,
    names: &conversion::iterable_probe::ProbeNames,
    requests: &[&str],
) -> Option<Error> {
    use conversion::iterable_probe::{FailedAlias, ProbeFailure};
    let BindgenError::ClangDiagnostic(diagnostics) = err else {
        return None;
    };
    let (request, problem) = match names.failure(diagnostics, PARSED_HEADER, probe_line)? {
        ProbeFailure::NameTaken => {
            return Some(Error::IterableProbeNameTaken {
                names: names.describe(),
                diagnostics: diagnostics.clone(),
            })
        }
        ProbeFailure::Request(index, FailedAlias::Range) => (
            requests[index],
            "is not a type C++ can name at global scope after the headers this include_cpp! block includes, which is where autocxx names it. Name the type as C++ spells it there, with its namespaces and any enclosing classes; a protected or private member class cannot be named there.",
        ),
        ProbeFailure::Request(index, FailedAlias::Item) => (
            requests[index],
            "names a type C++ cannot iterate as const: autocxx calls begin and end on a const object, as member functions where the type has them, else as free functions found by argument-dependent lookup with std::begin and std::end in scope, and dereferences what begin returns.",
        ),
    };
    Some(Error::IterableProbe {
        request: request.to_string(),
        problem,
        diagnostics: diagnostics.clone(),
    })
}

/// The `concrete!` directive clang refused, where an error it reported sits on
/// the probe autocxx appended for one, starting on line `probe_line`.
fn concrete_probe_failure(
    err: &BindgenError,
    probe_line: usize,
    probes: &conversion::concrete_probe::ConcreteProbes,
) -> Option<Error> {
    use conversion::concrete_probe::ConcreteProbeFailure;
    let BindgenError::ClangDiagnostic(diagnostics) = err else {
        return None;
    };
    Some(
        match probes.failure(diagnostics, PARSED_HEADER, probe_line)? {
            ConcreteProbeFailure::NameTaken => Error::ConcreteProbeNameTaken {
                names: probes.describe(),
                diagnostics: diagnostics.clone(),
            },
            ConcreteProbeFailure::Directive(index) => {
                let directive = probes.directive(index);
                if directive.is_import() {
                    Error::ImportProbe {
                        directive: directive.describe(),
                        diagnostics: diagnostics.clone(),
                    }
                } else {
                    Error::ConcreteProbe {
                        text: directive.text,
                        name: directive.name,
                        diagnostics: diagnostics.clone(),
                    }
                }
            }
        },
    )
}

/// Result type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

struct GenerationResults {
    item_mod: ItemMod,
    cpp: Option<CppFilePair>,
    #[allow(dead_code)]
    inc_dirs: Vec<PathBuf>,
    cxxgen_header_name: String,
    /// The bridge names of the types generated only because a holder or a
    /// map holds them.
    held_only: Vec<String>,
}
enum State {
    NotGenerated,
    ParseOnly,
    Generated(Box<GenerationResults>),
}

/// Code generation options.
#[derive(Default)]
pub struct CodegenOptions<'a> {
    // An option used by the test suite to force a more convoluted
    // route through our code, to uncover bugs.
    pub force_wrapper_gen: bool,
    /// Options about the C++ code generation.
    pub cpp_codegen_options: CppCodegenOptions<'a>,
}

/// The arguments autocxx parses headers with, before a caller's own.
///
/// The standard here is the one the headers are *parsed* at, which is not the
/// one the generated C++ is compiled at - the caller's `cc::Build` chooses that,
/// and autocxx generates C++ which compiles as C++14. C++17 is the parse
/// standard because a C++17 function type carries the function's exception
/// specification, which is the only way to learn which way a `noexcept(expr)`
/// operand resolved; see [`cpp_standard`]. It comes first in the argument
/// vector, so a caller who needs an older one can say so - see
/// [`builder::Builder::extra_clang_args`].
const AUTOCXX_CLANG_ARGS: &[&str; 8] = &[
    "-x",
    "c++",
    "-std=c++17",
    // Which symbols a shared library exports. bindgen reads it as a statement
    // about whether a symbol can be linked to at all, and drops every function,
    // and every static data member, whose visibility is not `default` - so
    // whatever visibility clang's driver happens to default to decides whether a
    // header binds anything. clang's WebAssembly driver defaults to `hidden`,
    // which is why a `wasm32-*` target bound types and none of their methods,
    // with nothing said about it anywhere: see google/autocxx#1508.
    //
    // Visibility is not a question autocxx can answer from a header, and none of
    // what it generates depends on the answer: the shims it writes are compiled
    // into the same artifact as the calls they serve, where a hidden symbol
    // links like any other. Where the definition is in a separate shared
    // library which does not export it, the binding now exists and the link
    // fails naming the symbol, rather than the method silently not being there.
    //
    // Saying `default` is what a host or cross compilation for any other target
    // already gets, so this restates a default rather than overriding anything
    // in the builds autocxx is used from, and it goes before a
    // caller's own arguments: `-fvisibility=hidden` in `extra_clang_args` still
    // wins, and still means bindgen drops what the header hides. Visibility of
    // the *compiled* C++ is a matter for the `cc::Build` the caller gets back.
    "-fvisibility=default",
    // C++17 removed three things a header written for an older standard may
    // still contain, and clang's diagnostic for each of them is an error by
    // default, which bindgen treats as fatal. Raising the standard autocxx
    // parses at must not stop it reading a header it read before, so each is
    // demoted to a warning - `-Wno-error=`, not `-Wno-`, which would silence it
    // outright and hide a real thing about the header. bindgen prints a
    // warning and carries on.
    //
    // These change only how loudly clang reports what it parsed. Nothing here
    // changes the declarations autocxx sees, which is why a library facility
    // C++17 removed - `std::auto_ptr` - is not addressed the same way and needs
    // the `-std=` escape instead.
    "-Wno-error=dynamic-exception-spec",
    "-Wno-error=register",
    "-Wno-error=increment-bool",
    "-DBINDGEN",
];

/// Implement to learn of the files this build process reads, so that your
/// build system can choose to rerun it if any of them changes in future.
///
/// The files are the Rust source containing `include_cpp!` and every header
/// the preprocessor opened while parsing it.
pub trait RebuildDependencyRecorder: std::fmt::Debug {
    /// Records that this autocxx build read the given file, so that a
    /// change to it invalidates what this build produced. Headers arrive
    /// as full paths; the Rust input arrives as the caller named it.
    fn record_dependency(&self, filename: &str);
}

/// Core of the autocxx engine.
///
/// The basic idea is this. We will run `bindgen` which will spit
/// out a ton of Rust code corresponding to all the types and functions
/// defined in C++. We'll then post-process that bindgen output
/// into a form suitable for ingestion by `cxx`.
/// (It's the `BridgeConverter` mod which does that.)
/// Along the way, the `bridge_converter` might tell us of additional
/// C++ code which we should generate, e.g. wrappers to move things
/// into and out of `UniquePtr`s.
///
/// # Build time
///
/// Everything here runs inside `autocxx_engine`, including the `libclang`
/// parse, because bindgen is vendored as `vendored_bindgen` rather than
/// depended upon. The exception is the final C++ codegen, which belongs to
/// `cxx_gen`.
///
/// ```text
///   .rs input (your source, containing include_cpp!)
///        |
///        v
///   File parser --> Config from include_cpp -----------------+
///                             |                              |
///                             | configures                   |
///                             v                              |
///   C++ headers --> +-- vendored_bindgen -------------+      |
///                   |  libclang parse --> bindgen IR  |      |
///                   +----------------|----------------+      |
///                                    v                       |
///                       bindgen generated bindings           |
///                                    |                       |
///                                    v                       |
///                             Parse with syn                 |
///                                    |                       |
///                                    v                       |
///                            'conversion' mod <--------------+
///                              |         |
///                              |         +-- autocxx C++ codegen --> C++ output
///                              v
///                     Generated .rs TokenStream
///                              |         |
///                              |         +-- autocxx .rs codegen --> .rs output
///                              v
///                      cxx_gen C++ codegen ------------------> C++ output
/// ```
///
/// The two arrows marked `C++ output` land in the same place: autocxx's own
/// C++ and cxx's are compiled and linked together below.
///
/// # `rustc` build time
///
/// ```text
///   .rs input, with the generated .rs output included into it
///        |
///        v
///   autocxx include_cpp! macro (autocxx_macro)
///        |
///        v
///   cxx procedural macro (cxx)
///        |
///        v
///   fully expanded Rust code ---+
///                               |
///                               +--> linker
///                               |
///   compiled C++ output --------+
/// ```
///
/// # A zoomed-in view of the "conversion" part
///
/// Parsing produces a list of APIs; each analysis phase then consumes that
/// list and emits a new one, parameterized by a richer set of metadata.
///
/// 1. Parse the bindgen mod into unanalyzed APIs, noting on the way which
///    type names a same-named C++ variable hides, and which names bindgen
///    defined twice. The Rust codegen needs both to repair the bindgen mod,
///    and this is the last point at which either is knowable.
/// 2. Typedef analysis: point bindgen-style typedef targets (`root::std::unique_ptr`)
///    at their cxx-style equivalents (`UniquePtr`).
/// 3. POD analysis: confirm that the types the user asked to be POD really are,
///    and mark dependent types. Everything else stays opaque.
/// 4. Discard static data whose type isn't exposed exactly as bindgen
///    declared it, since a static is re-exported by `use`ing bindgen's
///    declaration. POD structs and enums survive; everything else goes.
/// 5. Break the link on typedefs pointing at something we can't represent, and
///    use the typedef itself as a first-class type instead.
/// 6. Add base-class casts, and synthesize allocators and deallocators.
/// 7. Function materialization analysis: work out which functions are plain
///    entries in the `cxx::bridge` mod and which need a C++ wrapper function.
///    This is the most complex part of autocxx.
/// 8. Mark as abstract any type whose functions turned out to be pure
///    virtual, take its constructors away, and reject it outright if it is
///    nested inside another type, which cxx has no way to spell. Then
///    withdraw the constructors and allocators of any type whose destructor
///    is inaccessible, since Rust must never own one.
/// 9. Note which constructors, and which alloc and free functions, each type
///    depends on, so garbage collection doesn't take them later; and, now
///    that abstractness and constructors are settled, turn the functions
///    which can't be generated at all - protected ones, say - into ignored
///    items.
/// 10. Name check: confirm the names can be represented in cxx, and settle on
///     the name each type goes by inside the bridge mod's flat namespace.
/// 11. Turn any API which depends on an ignored item, or on a type we never
///     knew about at all, into an ignored item of its own carrying the
///     reason - rather than removing it silently.
/// 12. Garbage collection: follow the edges outwards from the allowlist, and
///     drop everything unreachable.
/// 13. C int analysis: spot the C types cxx cannot spell - the
///     variable-length integers, `void` and the C++ character types - and add
///     an API for each so the generated C++ declares a typedef for it.
/// 14. Confirm that every `generate!` still names something which survived
///     all of the above, and that every `derive!` names a type whose Rust
///     definition the user can actually see - and isn't asking for `Default`
///     on an enum.
///
/// The resulting analyzed APIs then feed both the `.cpp` codegen and the `.rs`
/// codegen.
pub struct IncludeCppEngine {
    config: IncludeCppConfig,
    /// Taken here, at the parse, because `config` is augmented afterwards -
    /// `confirm_complete`, discovered subclasses, `extern_rust_*` items and
    /// auto-allowlist entries - and the macro which looks these bindings up in
    /// a JSON archive sees only the block as written. See [`ConfigHash`].
    config_hash: ConfigHash,
    state: State,
    source_code: Option<Rc<String>>, // so we can create diagnostics
}

impl Parse for IncludeCppEngine {
    fn parse(input: ParseStream) -> ParseResult<Self> {
        let config = input.parse::<IncludeCppConfig>()?;
        let state = if config.parse_only {
            State::ParseOnly
        } else {
            State::NotGenerated
        };
        let config_hash = config.get_hash();
        Ok(Self {
            config,
            config_hash,
            state,
            source_code: None,
        })
    }
}

impl IncludeCppEngine {
    /// Parses the body of an `include_cpp!` macro found in `file_contents`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::MacroParsing`] when the body is not a valid
    /// `include_cpp!` configuration.
    pub fn new_from_syn(mac: Macro, file_contents: Rc<String>) -> Result<Self> {
        let mut this = mac
            .parse_body::<Self>()
            .map_err(|e| Error::MacroParsing(LocatedSynError::new(e, &file_contents)))?;
        this.source_code = Some(file_contents);
        Ok(this)
    }

    /// Used if we find that we're asked to auto-discover `extern_rust_type` and similar
    /// but didn't have any `include_cpp` macro at all.
    #[must_use]
    pub fn new_for_autodiscover() -> Self {
        let config = IncludeCppConfig::default();
        let config_hash = config.get_hash();
        Self {
            config,
            config_hash,
            state: State::NotGenerated,
            source_code: None,
        }
    }

    /// The key this block's bindings are filed under in a JSON archive.
    #[must_use]
    pub const fn config_hash(&self) -> ConfigHash {
        self.config_hash
    }

    #[must_use]
    pub const fn get_config(&self) -> &IncludeCppConfig {
        &self.config
    }

    /// The configuration, to change before bindings are generated.
    ///
    /// # Panics
    ///
    /// Panics unless the engine is still waiting to generate: after a
    /// successful [`Self::generate`], or for a `parse_only` configuration.
    pub fn config_mut(&mut self) -> &mut IncludeCppConfig {
        assert!(
            matches!(self.state, State::NotGenerated),
            "Can't alter config after generation commenced"
        );
        &mut self.config
    }

    fn build_header(&self) -> String {
        join(
            self.config
                .inclusions
                .iter()
                .map(|path| format!("#include \"{path}\"\n")),
            "",
        )
    }

    fn make_bindgen_builder(
        &self,
        inc_dirs: &[PathBuf],
        extra_clang_args: &[&str],
    ) -> bindgen::Builder {
        // The markers we ask bindgen for. Each is a fake type wrapping what it
        // marks, and every one of them is read off the syntax bindgen emits
        // and then stripped, so what they are declared *as* only has to keep
        // the bindgen mod compiling until then.
        //
        // `Const`, `Volatile` and `StdArray` are declared as transparent
        // aliases rather than newtypes, being the ones which land on types in
        // positions that also carry a value. `Volatile`'s own case is beside
        // the list below; the other two are these.
        //
        // A `const` variable's type sits beside the initializer bindgen emits
        // for it, and a `const` bitfield's accessors cast between the field
        // type and the allocation unit's integer (`self.x() as u32`). A
        // newtype makes both of those `error[E0605]: non-primitive cast`.
        //
        // A `std::array` is a POD struct's field, and a POD struct is emitted
        // for Rust to build and read: a newtype leaves the caller holding a
        // `__bindgen_marker_StdArray<[u8; 4]>` where the array is what they
        // wrote and what they compare against.
        //
        // An alias is invisible to all of it and just as visible to us, since
        // we match on the type bindgen printed.
        let bindgen_marker_newtypes = [
            "Opaque",
            "Reference",
            "RValueReference",
            "LongDouble",
            "Float128",
            "DataMemberPointer",
        ];
        // `Volatile` is an alias for the same reason `Const` is, and reaches
        // one of the same value-carrying positions: a `volatile` bitfield's
        // accessors cast between the field type and the allocation unit's
        // integer, so they return `__bindgen_marker_Volatile<u32>` out of a
        // `... as u32 as _`, which a newtype makes `error[E0605]`.
        //
        // `StdArray` is one for a value-carrying position of its own: it lands
        // on a POD struct's field, and a POD struct is emitted for Rust to
        // build and read, so a newtype leaves the caller holding a
        // `__bindgen_marker_StdArray<[u8; 4]>` where the array is what they
        // wrote and what they compare against.
        //
        // `NullPtr` is one so that whatever bindgen declares with it - a
        // field, a variable, a POD struct - keeps the `*const c_void` it had.
        // Only signatures read it, and they refuse it.
        let bindgen_marker_aliases = ["Const", "Volatile", "StdArray", "NullPtr"];
        let raw_line = bindgen_marker_newtypes
            .iter()
            .map(|t| {
                // `Default` because we ask bindgen to derive it for the
                // structs it generates, so that a struct containing bitfields
                // can be built in Rust without naming each field bindgen
                // added to it (see google/autocxx#1478), and
                // bindgen assumes these types of ours are as default-able as
                // anything else it emits - which they are, whenever what they
                // wrap is. It has to be the `derive`, not a hand-written impl:
                // `codegen_rs::bindgen_sanitizer` strips every hand-written
                // `impl Default` out of the bindgen mod, because bindgen's own
                // are zero-filling and unsound for us.
                format!(
                    "#[repr(transparent)] #[derive(Default)] \
                     pub struct __bindgen_marker_{t}<T: ?Sized>(T);"
                )
            })
            .chain(
                bindgen_marker_aliases
                    .iter()
                    .map(|t| format!("pub type __bindgen_marker_{t}<T> = T;")),
            )
            .join(" ");
        let bindgen_marker_types: Vec<_> = bindgen_marker_newtypes
            .iter()
            .chain(bindgen_marker_aliases.iter())
            .collect();
        let use_list = bindgen_marker_types
            .iter()
            .map(|t| format!("__bindgen_marker_{t}"))
            .join(", ");
        // bindgen names each C++ character type with a name of its own
        // invention rather than an integer; these bind those names to the
        // newtypes which represent them. `parse_bindgen` knows to skip them
        // rather than read them back as typedefs.
        let char_type_uses = known_types::CXX_CHARACTER_TYPES
            .iter()
            .map(|(_, bindgen_name, rs_name)| {
                format!("#[allow(unused_imports)] use {rs_name} as {bindgen_name};")
            })
            .join(" ");
        let all_module_raw_line =
            format!("#[allow(unused_imports)] use super::{{{use_list}}}; {char_type_uses}");

        let mut builder = bindgen::builder()
            .clang_args(make_clang_args(inc_dirs, extra_clang_args))
            .derive_copy(false)
            .derive_debug(false)
            // A struct with bitfields can only be built in Rust by filling in
            // the opaque allocation unit bindgen generates for them, which is
            // what `..Default::default()` is for. See google/autocxx#1478.
            .derive_default(true)
            // A C++ enum object may hold values no enumerator names, which a
            // Rust enum may not; `enum_style!` opts one back into a Rust enum.
            .default_enum_style(bindgen::EnumVariation::NewType {
                is_bitfield: false,
                is_global: false,
            })
            .formatter(if log::log_enabled!(log::Level::Info) {
                bindgen::Formatter::Rustfmt
            } else {
                bindgen::Formatter::None
            })
            .size_t_is_usize(true)
            .enable_cxx_namespaces()
            .generate_inline_functions(true)
            .respect_cxx_access_specs(true)
            .use_specific_virtual_function_receiver(true)
            .use_opaque_newtype_wrapper(true)
            .use_reference_newtype_wrapper(true)
            .use_const_newtype_wrapper(true)
            .use_volatile_newtype_wrapper(true)
            // Read off the syntax and stripped before anything else sees it:
            // see `conversion::parse::specializations`.
            .use_specialization_newtype_wrapper(true)
            // Likewise: see `conversion::parse::function_signatures`.
            .use_function_signature_marker(true)
            .use_function_pointer_marker(true)
            .use_long_double_newtype_wrapper(true)
            .use_float128_newtype_wrapper(true)
            .use_nullptr_newtype_wrapper(true)
            .represent_cxx_operators(true)
            .represent_std_array(true)
            .use_std_array_newtype_wrapper(true)
            .use_distinct_char16_t(true)
            .use_distinct_wchar_t(true)
            .use_distinct_char32_t(true)
            .use_distinct_char8_t(true)
            .generate_deleted_functions(true)
            .generate_pure_virtual_functions(true)
            .raw_line(raw_line)
            .every_module_raw_line(all_module_raw_line)
            .generate_private_functions(true)
            .dependent_qualified_types(true)
            // Off, and staying off.
            //
            // The assertions are correct and fire anyway, on the types autocxx
            // hands bindgen a substitute for.
            // `known_types` feeds bindgen a `replaces=` prelude in which
            // `std::vector` and `std::string` are one pointer each; bindgen
            // measures the real C++ type - 24 bytes for a `std::vector<int>` -
            // and Rust is left holding the 8-byte stand-in, as is every type
            // with such a member. The assertions worth having are the ones on
            // everything else, because a non-POD type's Rust representation is
            // `#[repr(transparent)]` around the bindgen struct, so bindgen's
            // layout is the layout Rust uses for it and a wrong one is the
            // unsoundness `codegen_rs::non_pod_struct` warns about. bindgen
            // skips an assertion only for types it decided were opaque itself,
            // and `layout_tests` is one global switch, so there is no asking
            // for the second set without the first.
            .layout_tests(false)
            // The member functions of a class template, which bindgen
            // otherwise discards while parsing. They are the only description
            // of what a concrete instantiation can be asked to do: bindgen
            // generates nothing for a specialization, so autocxx writes its own
            // shims from these. See google/autocxx#723.
            .report_template_member_functions(true)
            // The member function templates of any class, which bindgen
            // otherwise does not parse as members at all. autocxx cannot bind
            // one - calling it means choosing its template arguments - so what
            // this buys is the note which says the member is there, in place of
            // silence.
            .report_member_function_templates(true)
            // The conversion functions of any class, which bindgen otherwise
            // does not parse as members at all. The public ones become methods
            // autocxx binds as `to_<target>`; the report says which methods
            // those are, and is what a note stands on for one bindgen did not
            // generate.
            .generate_conversion_functions(true)
            .report_conversion_functions(true)
            // The call operators. The public ones become methods autocxx
            // binds as `call`; the report says which methods those are, and is
            // what a note stands on for one bindgen did not generate.
            .generate_call_operators(true)
            .report_call_operators(true)
            // The comparison operators: members, and non-members whose first
            // parameter is a class, which autocxx binds as methods of that
            // class named for the comparison. The report says which functions
            // those are, and which operators got none, `operator<=>` always.
            .generate_comparison_operators(true)
            // Every other overloaded operator but `operator=`, `operator()`
            // and the conversion functions: members, and non-members one of
            // whose first two parameters is a class, which autocxx binds as
            // methods of that class named for the operator. The report says
            // which functions those are, and which operators got none.
            .generate_overloaded_operators(true)
            // A comparison operator declared over an enum replaces the
            // built-in one std::less and std::equal_to would call, so a map
            // keyed by that enum gets no get.
            .report_comparison_operators(true)
            // Every namespace-scope function, function template and
            // using-declaration, which is what says whether `&ns::f` names
            // one function. See `analysis::fun::signature_check`.
            .report_namespace_scope_overload_set_members(true)
            // What a namespace-scope `using` names, for a `generate!`
            // directive naming something only a `using` brings in.
            .report_namespace_scope_using(true)
            // A program's specialization of std::hash, std::less or
            // std::equal_to for an enum replaces what a map keyed by it
            // calls, so the map gets no get.
            .report_standard_functor_specializations(true)
            // A function whose calling convention Rust lacks is called from
            // the C++ wrapper autocxx generates, by name, and the compiler
            // applies the convention.
            .emit_functions_with_unsupported_abi(true)
            // A member type its own class keeps from outside code, made public
            // by a using-declaration, is spelled through the class which
            // exposes it, the only name generated C++ may use.
            .expose_member_types_through_using(true)
            // The enumerators a class's using-declaration or
            // using-enum-declaration makes its members, as associated
            // constants of the class.
            .report_enumerators_through_using(true);

        // 3. Passes allowlist and other options to the bindgen::Builder equivalent
        //    to --output-style=cxx --allowlist=<as passed in>
        if let Some(allowlist) = self.config.bindgen_allowlist() {
            for a in allowlist {
                // One name, every kind of item bearing it. That is what
                // `generate!` means: the book tells users to write one for
                // "every *type* or *function*" they want, and never to say
                // which. Nor could they - `AllowlistEntry` distinguishes an
                // item from a namespace and nothing else, so the kind of an
                // item is not something the directive language can carry.
                // Saying it would take new syntax (`generate_type!`,
                // `generate_function!`) or a discovery pass to tell the user
                // what kinds exist under a name before they choose.
                //
                // Decision: allowlisting stays coarse. What that costs is that
                // where C++ really does declare more than one thing under one
                // name - `struct stat` and a `stat` variable, say - the
                // directive asks for all of them, and the user has no way to
                // say which they meant. `ApiVec::push` settles it instead: the
                // type keeps the name, a function of that name is refiled as a
                // stub under an invented one, and a variable of it is dropped.
                let original = format!("{a}_bindgen_original");
                builder = builder
                    .allowlist_type(through_anonymous_namespaces(&a))
                    .allowlist_function(through_anonymous_namespaces(&a))
                    .allowlist_function(through_anonymous_namespaces(&original))
                    .allowlist_var(through_anonymous_namespaces(&a));
                if let Some(escape) = conversion::escaped_variable_spelling(&a) {
                    builder = builder.allowlist_var(through_anonymous_namespaces(&escape));
                }
            }
            // So that a C++ item spelled as an unshadowing alias is among the
            // items the alias is numbered past.
            // A namespace is known of by what it holds.
            for name in [conversion::unshadowing_alias_pattern()]
                .into_iter()
                .chain(conversion::prelude_globals().map(regex::escape))
            {
                let within = format!("{name}::.*");
                builder = builder
                    .allowlist_type(&name)
                    .allowlist_function(&name)
                    .allowlist_function(format!("{name}_bindgen_original"))
                    .allowlist_var(&name)
                    .allowlist_type(&within)
                    .allowlist_function(&within)
                    .allowlist_var(&within);
            }
            // What a namespace-scope using-declaration names, for a
            // `generate!` of the name it makes visible: that name is
            // re-exported from it.
            for name in self.config.must_generate_list() {
                builder = builder.allowlist_through_namespace_scope_using(name);
            }
            builder = builder
                .allowlist_var(cpp_standard::PARSE_STANDARD_PROBE)
                .allowlist_var(layout_rules::ProbeNames::new(&self.config).constant());
            for alias in conversion::iterable_probe::ProbeNames::new(&self.config).all_aliases() {
                builder = builder.allowlist_type(alias);
            }
            for alias in conversion::concrete_probe::ConcreteProbes::new(&self.config).all_aliases()
            {
                builder = builder.allowlist_type(alias);
            }
        }

        for probe in layout_rules::ProbeNames::new(&self.config).structs_to_block() {
            builder = builder.blocklist_type(probe);
        }

        // Per-enum overrides of `default_enum_style` above, from `enum_style!`.
        for (name, style) in self.config.enum_styles_for_bindgen() {
            let name = through_anonymous_namespaces(&name);
            builder = match style {
                EnumStyle::BitfieldEnum => builder.bitfield_enum(name),
                EnumStyle::NewtypeEnum => builder.newtype_enum(name),
                EnumStyle::RustifiedEnum => builder.rustified_enum(name),
                EnumStyle::RustifiedNonExhaustiveEnum => {
                    builder.rustified_non_exhaustive_enum(name)
                }
            };
        }

        for item in self.config.get_opaquelist() {
            builder = builder.opaque_type(through_anonymous_namespaces(item));
        }

        // Make C++ standard library implementation details opaque.
        // Names such as std::__tree (libc++) or std::_Rb_tree
        // (libstdc++) are reserved implementation-detail names which
        // bindgen descends into when a user type holds a std container
        // member; with newer standard library headers this produces
        // uncompilable bindings (unresolved template parameters such
        // as _CharT or _Hashtable). See google/autocxx#1491 and
        // google/autocxx#1480. Opaque types keep the correct layout
        // (a [u8; N] blob), so containing structs still work. This is
        // deliberately scoped to reserved names: ordinary std types
        // and user types are unaffected, so the implicit-constructor
        // analysis discussed below still sees the fields it needs.
        for pattern in [
            // libc++ details, e.g. std::__tree, std::__hash_table
            "std::__[a-zA-Z0-9_]+.*",
            // libstdc++ and MSVC STL details, e.g. std::_Rb_tree, std::_Tree
            "std::_[A-Z].*",
            "__gnu_cxx::.*",
        ] {
            builder = builder.opaque_type(pattern);
        }

        // At this point it woul be great to use `Builder::opaque_type` for
        // everything which is on the allowlist but not on the POD list.
        // This would free us from a large proportion of bindgen bugs which
        // are dealing with obscure templated types. Unfortunately, even
        // for types which we expose to the user as opaque (non-POD), autocxx
        // internally still cares about seeing what fields they've got because
        // we make decisions about implicit constructors on that basis.
        // So, for now, we can't do that. Perhaps in future bindgen could
        // gain an option to generate any implicit constructors, if that
        // information is exposed by clang. That would remove a lot of
        // autocxx complexity and would allow us to request opaque types.

        log::info!(
            "Bindgen flags would be: {}",
            builder
                .command_line_flags()
                .into_iter()
                .map(|f| format!("\"{f}\""))
                .join(" ")
        );
        builder
    }

    #[must_use]
    pub fn get_rs_filename(&self) -> String {
        self.config.get_rs_filename()
    }

    /// Generate the Rust bindings. Call `generate` first.
    ///
    /// # Panics
    ///
    /// Panics while the engine is still waiting to generate: before a
    /// successful [`Self::generate`], or after a failed one. A `parse_only`
    /// configuration has no bindings and does not panic.
    #[must_use]
    pub fn get_rs_output(&self) -> RsOutput<'_> {
        RsOutput {
            config: &self.config,
            config_hash: self.config_hash,
            rs: match &self.state {
                State::NotGenerated => panic!("Generate first"),
                State::Generated(gen_results) => Some(&gen_results.item_mod),
                State::ParseOnly => None,
            },
        }
    }

    /// The types and functions whose cxx support this block's bridge defines
    /// under names another block's could share; none before generation or
    /// for a `parse_only` block.
    pub(crate) fn glue(&self) -> shared_glue::Glue {
        match &self.state {
            State::Generated(gen_results) => shared_glue::glue_of(
                &gen_results.item_mod,
                |rust_name| {
                    self.config
                        .concretes
                        .0
                        .iter()
                        .find(|(_, id)| *id == rust_name)
                        .map(|(cpp, _)| cpp.clone())
                },
                |ident| gen_results.held_only.iter().any(|held| held == ident),
            ),
            State::NotGenerated | State::ParseOnly => shared_glue::Glue::default(),
        }
    }

    /// Returns the name of the mod which this `include_cpp!` will generate.
    /// Can and should be used to ensure multiple mods in a file don't conflict.
    #[must_use]
    pub fn get_mod_name(&self) -> String {
        self.config.get_mod_name().to_string()
    }

    fn parse_bindings(bindings: &bindgen::Bindings) -> Result<ItemMod> {
        // This bindings object is actually a TokenStream internally and we're wasting
        // effort converting to and from string. We could enhance the bindgen API
        // in future.
        let bindings = bindings.to_string();
        // Manually add the mod ffi {} so that we can ask syn to parse
        // into a single construct.
        let bindings = format!("mod bindgen {{ {bindings} }}");
        info!("Bindings: {bindings}");
        syn::parse_str::<ItemMod>(&bindings)
            .map_err(|e| Error::BindingsParsing(LocatedSynError::new(e, &bindings)))
    }

    /// Actually examine the headers to find out what needs generating.
    /// Most errors occur at this stage as we fail to interpret the C++
    /// headers properly.
    ///
    /// See documentation for this type for flow diagrams and more details.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](enum@Error) when bindgen cannot parse the headers or its output,
    /// when the headers or directives ask for something autocxx refuses, or when
    /// a probe compilation fails.
    ///
    /// # Panics
    ///
    /// Panics if an earlier call generated bindings successfully, if an
    /// include directory is not valid UTF-8 or if the file `AUTOCXX_PREPROCESS`
    /// or `AUTOCXX_REPRO_CASE` names cannot be produced or written. Producing
    /// one fails, even where the file is writable, when clang cannot be run,
    /// when it fails to preprocess the header or when a temporary file cannot
    /// be made; a failure leaves the file as it was. For a `parse_only`
    /// configuration every call does nothing and returns `Ok`.
    pub fn generate(
        &mut self,
        inc_dirs: Vec<PathBuf>,
        extra_clang_args: &[&str],
        dep_recorder: Option<Box<dyn RebuildDependencyRecorder>>,
        codegen_options: &CodegenOptions,
    ) -> Result<()> {
        // If we are in parse only mode, do nothing. This is used for
        // doc tests to ensure the parsing is valid, but we can't expect
        // valid C++ header files or linkers to allow a complete build.
        match self.state {
            State::ParseOnly => return Ok(()),
            State::NotGenerated => {}
            State::Generated(_) => panic!("Only call generate once"),
        }

        // Everything downstream reads the allowlist as settled; an unsettled
        // one is a state those readers treat as impossible. This is the last
        // point at which a directive or a discovered item could still have been
        // added, so settle it here rather than relying on every caller to.
        // Doing so does not move the archive key, which is a hash of the block
        // as written, taken when it was parsed.
        self.config.confirm_complete();

        if matches!(
            self.config.unsafe_policy,
            UnsafePolicy::ReferencesWrappedAllFunctionsSafe
        ) && !rustversion::cfg!(nightly)
        {
            return Err(Error::WrappedReferencesButNoArbitrarySelfTypes);
        }

        let parse_callback_results =
            Rc::new(RefCell::new(UnindexedParseCallbackResults::default()));
        let mod_name = self.config.get_mod_name();
        let mut builder = self
            .make_bindgen_builder(&inc_dirs, extra_clang_args)
            .parse_callbacks(Box::new(AutocxxParseCallbacks::new(
                dep_recorder,
                parse_callback_results.clone(),
            )));
        let header_contents = self.build_header();
        self.dump_header_if_so_configured(&header_contents, &inc_dirs, extra_clang_args);
        let header_and_prelude = format!(
            "{}\n\n{}\n\n{}{}",
            known_types().get_prelude(),
            header_contents,
            cpp_standard::parse_standard_probe(),
            layout_rules::ProbeNames::new(&self.config).probe_text()
        );
        let iterable_requests: Vec<&str> = self.config.iterable_requests().collect();
        let iterable_probe_names = conversion::iterable_probe::ProbeNames::new(&self.config);
        let iterable_probe_line = header_and_prelude.lines().count() + 1;
        let header_and_prelude = format!(
            "{header_and_prelude}{}",
            iterable_probe_names.probe_text(&iterable_requests)
        );
        let concrete_probes = conversion::concrete_probe::ConcreteProbes::new(&self.config);
        let concrete_probe_line = header_and_prelude.lines().count() + 1;
        let header_and_prelude = format!("{header_and_prelude}{}", concrete_probes.probe_text());
        log::info!("Header and prelude for bindgen:\n{header_and_prelude}");
        builder = builder.header_contents(PARSED_HEADER, &header_and_prelude);

        conversion::begin_parity_unit();
        let bindings = builder.generate();
        if conversion::parity_enabled() {
            conversion::observe_parity_input(&conversion::ParityInput {
                header_name: PARSED_HEADER,
                header: &header_and_prelude,
                args: bindgen_parse_args(&inc_dirs, extra_clang_args),
                select: self.config.must_generate_list().collect(),
                blocked: self.config.get_blocklist().map(str::to_string).collect(),
                generate_all: self.config.bindgen_allowlist().is_none(),
                include_dirs: &inc_dirs,
            });
        }
        let bindings = bindings.map_err(|err| {
            iterable_probe_failure(
                &err,
                iterable_probe_line,
                &iterable_probe_names,
                &iterable_requests,
            )
            .or_else(|| concrete_probe_failure(&err, concrete_probe_line, &concrete_probes))
            .unwrap_or(Error::Bindgen(err))
        })?;
        let mut bindings = Self::parse_bindings(&bindings)?;
        let parse_cplusplus = cpp_standard::take_parse_standard(&mut bindings);
        let layout_rules = layout_rules::ProbeNames::new(&self.config).take(&mut bindings);
        let parse_callback_results = parse_callback_results.take();
        log::info!("Parse callback results: {parse_callback_results:?}");
        let parse_callback_results = parse_callback_results.index(
            cpp_standard::exception_specifications_are_part_of_the_type(parse_cplusplus),
        );
        // Asked of the directives alone, not of an earlier conversion's list.
        self.config.set_reached_through_using(Vec::new());
        let mut reached_through_using: Vec<String> = self
            .config
            .must_generate_list()
            .filter_map(|directive| {
                parse_callback_results
                    .usings()
                    .generated_through_using(&directive)
            })
            .flatten()
            .collect();
        // A class is wanted where a directive names it or a `using` reaches
        // it, a member type re-exported on a wanted class included: repeated
        // until nothing more is reached.
        loop {
            let member_types: Vec<String> = parse_callback_results
                .usings()
                .member_types_reached(|class| {
                    conversion::ApiName::new_from_qualified_name_and_cpp_name(
                        class.clone(),
                        parse_callback_results.get_original_name(class),
                    )
                    .cpp_spellings()
                    .any(|spelling| {
                        self.config.is_on_allowlist(&spelling)
                            || reached_through_using.contains(&spelling)
                    })
                })
                .into_iter()
                .filter(|reached| !reached_through_using.contains(reached))
                .collect();
            if member_types.is_empty() {
                break;
            }
            reached_through_using.extend(member_types);
        }
        self.config.set_reached_through_using(reached_through_using);

        // Source code contents just used for diagnostics - if we don't have it,
        // use a blank string and miette will not attempt to annotate it nicely.
        let source_file_contents = self
            .source_code
            .clone()
            .unwrap_or_else(|| Rc::new(String::new()));

        let converter = BridgeConverter::new(
            &self.config.inclusions,
            &self.config,
            clang_target::expected_wchar_t_size(extra_clang_args),
            parse_cplusplus,
            clang_target::generated_code_targets_msvc(extra_clang_args),
        )
        .with_layout_rules(layout_rules);

        let conversion = converter
            .convert(
                bindings,
                &parse_callback_results,
                &self.config.unsafe_policy,
                header_contents,
                codegen_options,
                &source_file_contents,
            )
            .map_err(Error::Conversion)?;
        let items = conversion.rs;
        let new_bindings: ItemMod = parse_quote! {
            #[allow(non_snake_case)]
            #[allow(dead_code)]
            #[allow(non_upper_case_globals)]
            #[allow(non_camel_case_types)]
            // Names taken from C++: a method called `add` or `next`, a class
            // called `JSON`.
            #[allow(clippy::should_implement_trait)]
            #[allow(clippy::upper_case_acronyms)]
            // What the bindings name, deprecated declarations among them, they
            // name to bind them. Code outside names them through the
            // definitions, which carry C++'s `#[deprecated]`.
            #[allow(deprecated)]
            #[doc = "Generated using autocxx - do not edit directly"]
            #[doc = "@generated"]
            mod #mod_name {
                #(#items)*
            }
        };
        info!(
            "New bindings:\n{}",
            rust_pretty_printer::pretty_print(&new_bindings)
        );
        self.state = State::Generated(Box::new(GenerationResults {
            item_mod: new_bindings,
            cpp: conversion.cpp,
            inc_dirs,
            cxxgen_header_name: conversion.cxxgen_header_name,
            held_only: conversion.held_only,
        }));
        Ok(())
    }

    /// Return the include directories used for this `include_cpp` invocation.
    #[cfg(any(test, feature = "build"))]
    fn include_dirs(&self) -> impl Iterator<Item = &PathBuf> {
        let inc_dirs: &[PathBuf] = match &self.state {
            State::Generated(gen_results) => &gen_results.inc_dirs,
            // A parse-only block's headers are compiled by nothing.
            State::ParseOnly => &[],
            State::NotGenerated => panic!("Must call generate() before include_dirs()"),
        };
        inc_dirs.iter()
    }

    fn dump_header_if_so_configured(
        &self,
        header: &str,
        inc_dirs: &[PathBuf],
        extra_clang_args: &[&str],
    ) {
        // `Error` has no variant for this, and one cannot be added without
        // changing the public API.
        if let Ok(output_path) = std::env::var(AUTOCXX_PREPROCESS) {
            if let Err(err) =
                write_diagnostic_output(AUTOCXX_PREPROCESS, PathBuf::from(output_path), || {
                    self.preprocessed_header(&get_clang_path(), header, inc_dirs, extra_clang_args)
                })
            {
                panic!("{err}");
            }
        }
        #[cfg(feature = "reproduction_case")]
        if let Ok(output_path) = std::env::var(AUTOCXX_REPRO_CASE) {
            if let Err(err) =
                write_diagnostic_output(AUTOCXX_REPRO_CASE, PathBuf::from(output_path), || {
                    self.repro_case(&get_clang_path(), header, inc_dirs, extra_clang_args)
                })
            {
                panic!("{err}");
            }
        }
    }

    /// The header and configuration as `tools/reduce` reads them.
    #[cfg(feature = "reproduction_case")]
    fn repro_case(
        &self,
        clang: &str,
        header: &str,
        inc_dirs: &[PathBuf],
        extra_clang_args: &[&str],
    ) -> std::io::Result<Vec<u8>> {
        let header = self.preprocessed_header(clang, header, inc_dirs, extra_clang_args)?;
        let header = String::from_utf8_lossy(&header);
        let config = self.config.to_token_stream().to_string();
        let json = serde_json::json!({
            "header": header,
            "config": config
        });
        Ok(serde_json::to_vec(&json)?)
    }

    /// `header` preprocessed by the clang named `clang`, with the system
    /// headers generated C++ needs.
    fn preprocessed_header(
        &self,
        clang: &str,
        header: &str,
        inc_dirs: &[PathBuf],
        extra_clang_args: &[&str],
    ) -> std::io::Result<Vec<u8>> {
        // Include a load of system headers at the end of the preprocessed output,
        // because we would like to be able to generate bindings from the
        // preprocessed header, and then build those bindings. The C++ parts
        // of those bindings might need things inside these various headers;
        // we make sure all these definitions and declarations are inside
        // this one header file so that the reduction process does not have
        // to refer to local headers on the reduction machine too.
        let suffix = ALL_KNOWN_SYSTEM_HEADERS
            .iter()
            .map(|hdr| format!("#include <{hdr}>\n"))
            .join("\n");
        let input = format!("/*\nautocxx config:\n\n{:?}\n\nend autocxx config.\nautocxx preprocessed input:\n*/\n\n{}\n\n/* autocxx: extra headers added below for completeness. */\n\n{}\n{}\n",
            self.config, header, suffix, cxx_gen::HEADER);
        let mut tf = NamedTempFile::new()?;
        write!(tf, "{input}")?;
        let tp = tf.into_temp_path();
        run_preprocessor(
            clang,
            &tp,
            inc_dirs,
            extra_clang_args,
            &mut std::io::stderr(),
        )
    }
}

/// Writes what `produce` makes to `output_path`, the file the environment
/// variable `variable` names. The file is replaced only once its contents are
/// complete, so a failure leaves what was there.
fn write_diagnostic_output(
    variable: &'static str,
    output_path: PathBuf,
    produce: impl FnOnce() -> std::io::Result<Vec<u8>>,
) -> Result<(), DiagnosticOutputError> {
    let contents = match produce() {
        Ok(contents) => contents,
        Err(err) => {
            return Err(DiagnosticOutputError::Produce {
                variable,
                path: output_path,
                err,
            })
        }
    };
    replace_file(&output_path, &contents).map_err(|err| DiagnosticOutputError::Write {
        variable,
        path: output_path,
        err,
    })
}

/// Replaces `path` with `contents` by a rename from beside it, which is
/// atomic; the staged file is removed if anything fails.
fn replace_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let mut staged = NamedTempFile::new_in(dir)?;
    staged.write_all(contents)?;
    staged.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// This is a list of all the headers known to be included in generated
/// C++ by cxx. We only use this when `AUTOCXX_PERPROCESS` is set to true,
/// in an attempt to make the resulting preprocessed header more hermetic.
/// We clearly should _not_ use this in any other circumstance; obviously
/// we'd then want to add an API to `cxx_gen` such that we could retrieve
/// that information from source.
static ALL_KNOWN_SYSTEM_HEADERS: &[&str] = &[
    "memory",
    "string",
    "algorithm",
    "array",
    "cassert",
    "cstddef",
    "cstdint",
    "cstring",
    "exception",
    "functional",
    "initializer_list",
    "iterator",
    "memory",
    "new",
    "stdexcept",
    "type_traits",
    "utility",
    "vector",
    "sys/types.h",
];

/// Generates the C++ side of the bridge `rs` declares.
///
/// # Errors
///
/// Returns cxx's error when it refuses the bridge.
pub fn do_cxx_cpp_generation(
    rs: TokenStream2,
    cpp_codegen_options: &CppCodegenOptions,
    cxxgen_header_name: String,
) -> Result<CppFilePair, cxx_gen::Error> {
    let mut opt = cxx_gen::Opt::default();
    opt.cxx_impl_annotations
        .clone_from(&cpp_codegen_options.cxx_impl_annotations);
    let cxx_generated = on_generation_stack(|| cxx_gen::generate_header_and_cc(rs, &opt))?;
    // cxx's shims and aliases name every bound type and function, deprecated
    // ones too, for the bindings rather than as a use; the user's headers they
    // include first are read inside the silencing, for clang's report of a
    // deprecated member at its class's declaration.
    let silenced =
        |code: &[u8]| conversion::silence_availability(&String::from_utf8_lossy(code)).into_bytes();
    let header = silenced(&cxx_generated.header);
    let mut implementation = conversion::define_generated_source().into_bytes();
    implementation.extend(silenced(&cxx_generated.implementation));
    Ok(CppFilePair {
        header: strip_system_headers(header, cpp_codegen_options.suppress_system_headers),
        header_name: cxxgen_header_name,
        implementation: Some(strip_system_headers(
            implementation,
            cpp_codegen_options.suppress_system_headers,
        )),
    })
}

#[must_use]
pub fn get_cxx_header_bytes(suppress_system_headers: bool) -> Vec<u8> {
    strip_system_headers(cxx_gen::HEADER.as_bytes().to_vec(), suppress_system_headers)
}

fn strip_system_headers(input: Vec<u8>, suppress_system_headers: bool) -> Vec<u8> {
    if suppress_system_headers {
        std::str::from_utf8(&input)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with("#include <"))
            .join("\n")
            .as_bytes()
            .to_vec()
    } else {
        input
    }
}

impl CppBuildable for IncludeCppEngine {
    /// Generate C++-side bindings for these APIs. Call `generate` first.
    fn generate_h_and_cxx(
        &self,
        cpp_codegen_options: &CppCodegenOptions,
    ) -> Result<GeneratedCpp, cxx_gen::Error> {
        let mut files = Vec::new();
        match &self.state {
            // A parse-only block generates no Rust either.
            State::ParseOnly => {}
            State::NotGenerated => panic!("Call generate() first"),
            State::Generated(gen_results) => {
                let rs = on_generation_stack(|| gen_results.item_mod.to_token_stream());
                files.push(do_cxx_cpp_generation(
                    rs,
                    cpp_codegen_options,
                    gen_results.cxxgen_header_name.clone(),
                )?);
                if let Some(cpp_file_pair) = &gen_results.cpp {
                    files.push(cpp_file_pair.clone());
                }
            }
        }
        Ok(GeneratedCpp(files))
    }
}

/// Get clang args as if we were operating clang the same way as we operate
/// bindgen.
///
/// # Panics
///
/// The returned iterator panics on an include directory whose path is not
/// valid UTF-8.
pub fn make_clang_args<'a>(
    incs: &'a [PathBuf],
    extra_args: &'a [&str],
) -> impl Iterator<Item = String> + 'a {
    // Which target to parse for, where clang would otherwise guess wrong -
    // see `clang_target`. Nothing here when the caller has already said.
    let target_arg = clang_target::extra_clang_target_arg(extra_args);
    // AUTOCXX_CLANG_ARGS come first so that any defaults defined there(e.g. for the `-std`
    // argument) can be overridden by extra_args.
    AUTOCXX_CLANG_ARGS
        .iter()
        .map(std::string::ToString::to_string)
        .chain(target_arg)
        .chain(incs.iter().map(|i| format!("-I{}", i.to_str().unwrap())))
        .chain(extra_args.iter().map(std::string::ToString::to_string))
}

/// The clang arguments bindgen parses with: [`make_clang_args`], then what
/// bindgen adds itself from the environment and the `-isystem` directories
/// it asks the `clang` next to the loaded libclang for, each the way bindgen
/// does it (`bindgen/lib.rs`, `Bindings::generate`, with
/// `150-clang-next-to-libclang.patch`). The `--target=` bindgen inserts for a
/// cross build that names none is not among them.
fn bindgen_parse_args(incs: &[PathBuf], extra_args: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = make_clang_args(incs, extra_args).collect();
    args.extend(clang_target::bindgen_env_clang_args());
    let mut skip_value = false;
    let for_clang_sys: Vec<String> = args
        .iter()
        .filter(|arg| {
            if std::mem::take(&mut skip_value) {
                return false;
            }
            if *arg == "-I" || *arg == "--include-directory" {
                skip_value = true;
                return false;
            }
            !(arg.starts_with("-I") || arg.starts_with("--include-directory="))
        })
        .cloned()
        .collect();
    let detected = clang_sys::support::Clang::find(libclang_directory().as_deref(), &for_clang_sys)
        .and_then(|clang| clang.cpp_search_paths)
        .unwrap_or_default();
    for path in detected {
        if let Ok(path) = path.into_os_string().into_string() {
            args.push("-isystem".into());
            args.push(path);
        }
    }
    args
}

/// The directory of the loaded libclang, which bindgen searches for `clang`
/// first.
#[cfg(feature = "runtime")]
fn libclang_directory() -> Option<PathBuf> {
    let library = clang_sys::get_library()?;
    library.path().parent().map(Path::to_path_buf)
}

#[cfg(not(feature = "runtime"))]
const fn libclang_directory() -> Option<PathBuf> {
    None
}

/// [`make_clang_args`] as a command line takes them, where an include
/// directory need not be valid UTF-8. In the same order.
fn os_clang_args<'a>(
    incs: &'a [PathBuf],
    extra_args: &'a [&str],
) -> impl Iterator<Item = OsString> + 'a {
    let target_arg = clang_target::extra_clang_target_arg(extra_args);
    AUTOCXX_CLANG_ARGS
        .iter()
        .map(OsString::from)
        .chain(target_arg.map(OsString::from))
        .chain(incs.iter().map(|dir| {
            let mut arg = OsString::from("-I");
            arg.push(dir);
            arg
        }))
        .chain(extra_args.iter().map(OsString::from))
}

/// Preprocess a file using the same options
/// as is used by autocxx. Input: `listing_path`, output: `preprocess_path`.
///
/// # Errors
///
/// Returns an I/O error when clang cannot be run, when it fails to preprocess
/// the file (the error carries clang's diagnostics), when its warnings cannot
/// be written to stderr or when `preprocess_path` cannot be created or written.
pub fn preprocess(
    listing_path: &Path,
    preprocess_path: &Path,
    incs: &[PathBuf],
    extra_clang_args: &[&str],
) -> Result<(), std::io::Error> {
    preprocess_with(
        &get_clang_path(),
        listing_path,
        preprocess_path,
        incs,
        extra_clang_args,
    )
}

/// [`preprocess`] with the clang named `clang`.
fn preprocess_with(
    clang: &str,
    listing_path: &Path,
    preprocess_path: &Path,
    incs: &[PathBuf],
    extra_clang_args: &[&str],
) -> Result<(), std::io::Error> {
    let preprocessed = run_preprocessor(
        clang,
        listing_path,
        incs,
        extra_clang_args,
        &mut std::io::stderr(),
    )?;
    let mut file = File::create(preprocess_path)?;
    file.write_all(&preprocessed)?;
    Ok(())
}

/// What the clang named `clang` preprocesses `listing_path` to. What it
/// reports on success goes to `warnings` unchanged.
fn run_preprocessor(
    clang: &str,
    listing_path: &Path,
    incs: &[PathBuf],
    extra_clang_args: &[&str],
    warnings: &mut dyn Write,
) -> Result<Vec<u8>, std::io::Error> {
    let mut cmd = Command::new(clang);
    cmd.arg("-E");
    cmd.arg("-C");
    cmd.args(os_clang_args(incs, extra_clang_args));
    cmd.arg(listing_path);
    let result = cmd.output().map_err(|err| {
        std::io::Error::new(
            err.kind(),
            format!(
                "could not run {clang} to preprocess {}: {err}. Set CLANG_PATH to the clang to use.",
                listing_path.display()
            ),
        )
    })?;
    if !result.status.success() {
        return Err(std::io::Error::other(format!(
            "{clang} could not preprocess {} ({}){}",
            listing_path.display(),
            result.status,
            failure_diagnostics(&result.stderr)
        )));
    }
    warnings.write_all(&result.stderr).map_err(|err| {
        std::io::Error::new(
            err.kind(),
            format!(
                "could not write the warnings {clang} gave for {}: {err}",
                listing_path.display()
            ),
        )
    })?;
    Ok(result.stdout)
}

/// The end of the error for a failed preprocessor which wrote `stderr`.
fn failure_diagnostics(stderr: &[u8]) -> String {
    let diagnostics = String::from_utf8_lossy(stderr);
    let diagnostics = diagnostics.trim_end();
    if diagnostics.is_empty() {
        " and wrote no diagnostics.".to_string()
    } else {
        format!(":\n{diagnostics}")
    }
}

/// Get the path to clang which is effective for any preprocessing
/// operations done by autocxx.
#[must_use]
pub fn get_clang_path() -> String {
    // `CLANG_PATH` is the environment variable that clang-sys uses to specify
    // the path to Clang, so in most cases where someone is using a compiler
    // that's not on the path, things should just work. We also check `CXX`,
    // since some users may have set that.
    std::env::var("CLANG_PATH")
        .or_else(|_| std::env::var("CXX"))
        .unwrap_or_else(|_| "clang++".to_string())
}

/// Function to generate the desired name of the header containing autocxx's
/// extra generated C++.
/// Newtype wrapper so we can give it a [`Default`].
pub struct AutocxxgenHeaderNamer<'a>(pub Box<dyn 'a + Fn(String) -> String>);

impl Default for AutocxxgenHeaderNamer<'static> {
    fn default() -> Self {
        Self(Box::new(|mod_name| format!("autocxxgen_{mod_name}.h")))
    }
}

impl AutocxxgenHeaderNamer<'_> {
    fn name_header(&self, mod_name: String) -> String {
        self.0(mod_name)
    }
}

/// Function to generate the desired name of the header containing cxx's
/// declarations.
/// Newtype wrapper so we can give it a [`Default`].
pub struct CxxgenHeaderNamer<'a>(pub Box<dyn 'a + Fn() -> String>);

impl Default for CxxgenHeaderNamer<'static> {
    fn default() -> Self {
        // The default implementation here is to name these headers
        // cxxgen.h, cxxgen1.h, cxxgen2.h etc.
        // These names are not especially predictable by callers and this
        // behavior is not tested anywhere - so this is considered semi-
        // supported, at best. This only comes into play in the rare case
        // that you're generating bindings to multiple include_cpp!
        // or a mix of include_cpp! and #[cxx::bridge] bindings.
        let header_counter = Rc::new(RefCell::new(0));
        Self(Box::new(move || {
            let header_counter = header_counter.clone();
            let header_counter_cell = header_counter.as_ref();
            let mut header_counter = header_counter_cell.borrow_mut();
            if *header_counter == 0 {
                *header_counter += 1;
                "cxxgen.h".into()
            } else {
                let count = *header_counter;
                *header_counter += 1;
                format!("cxxgen{count}.h")
            }
        }))
    }
}

impl CxxgenHeaderNamer<'_> {
    fn name_header(&self) -> String {
        self.0()
    }
}

/// Options for C++ codegen
#[derive(Default)]
pub struct CppCodegenOptions<'a> {
    /// Whether to avoid generating `#include <some-system-header>`.
    /// You may wish to do this to make a hermetic test case with no
    /// external dependencies.
    pub suppress_system_headers: bool,
    /// Optionally, a prefix to put before `cxx.h` in `#include "cxx.h"`. This is a header file
    /// from the `cxx` crate.
    pub path_to_cxx_h: Option<String>,
    /// Optionally, a prefix to put before `cxxgen.h` in `#include "cxxgen.h"`. This is a header
    /// file which we generate.
    pub path_to_cxxgen_h: Option<String>,
    /// Optionally, a function called to determine the name that will be used
    /// for the autocxxgen.h file.
    /// The function is passed the name of the module generated by each `include_cpp`,
    /// configured via `name`. These will be unique.
    pub autocxxgen_header_namer: AutocxxgenHeaderNamer<'a>,
    /// A function to generate the name of the cxxgen.h header that should be output.
    pub cxxgen_header_namer: CxxgenHeaderNamer<'a>,
    /// An annotation optionally to include on each C++ function.
    /// For example to export the symbol from a library.
    pub cxx_impl_annotations: Option<String>,
}

fn proc_macro_span_to_miette_span(span: &proc_macro2::Span) -> SourceSpan {
    // A proc_macro2::Span stores its location as a byte offset. But there are
    // no APIs to get that offset out.
    // We could use `.start()` and `.end()` to get the line + column numbers, but it appears
    // they're a little buggy. Hence we do this, to get the offsets directly across into
    // miette.
    struct Err;
    let r: Result<(usize, usize), Err> = (|| {
        let span_desc = format!("{span:?}");
        let re = Regex::new(r"(\d+)..(\d+)").unwrap();
        let captures = re.captures(&span_desc).ok_or(Err)?;
        let start = captures.get(1).ok_or(Err)?;
        let start: usize = start.as_str().parse().map_err(|_| Err)?;
        let start = start.saturating_sub(1); // proc_macro::Span offsets seem to be off-by-one
        let end = captures.get(2).ok_or(Err)?;
        let end: usize = end.as_str().parse().map_err(|_| Err)?;
        let end = end.saturating_sub(1); // proc_macro::Span offsets seem to be off-by-one
        Ok((start, end.saturating_sub(start)))
    })();
    let (start, len) = r.unwrap_or((0, 0));
    SourceSpan::new(SourceOffset::from(start), len)
}

#[cfg(test)]
mod dependent_qualified_type_tests {
    //! The vendored bindgen can give a member whose type is named through a
    //! template parameter - `typename T::Inner` - that type, as an associated
    //! type of a generated trait, instead of an opaque blob. autocxx does not
    //! ask for it yet (see `dependent_qualified_types` for what still stands in
    //! the way), so these are what exercise it.

    use super::bindgen;

    const HDR: &str = "
        namespace ns {
        struct Inner { typedef int related_type; };
        template <typename T> class Container {
        public:
            typename T::related_type contents_;
            const typename T::related_type* ptr_;
        };
        typedef Container<Inner> Concrete;
        template <typename T> class ByCallback {
        public:
            void (*cb)(typename T::related_type);
        };
        }
    ";

    fn generate(dependent_qualified_types: bool) -> String {
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++14"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .dependent_qualified_types(dependent_qualified_types)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
    }

    #[test]
    fn dependent_qualified_type_becomes_an_associated_type() {
        let rs = generate(true);
        // The trait is declared in the root module, which is where the
        // dependent qualified types needing it are parented, and named from
        // `ns` through that module.
        assert!(
            rs.contains("pub trait __bindgen_has_inner_type_related_type"),
            "{rs}"
        );
        assert!(
            rs.contains("impl root :: __bindgen_has_inner_type_related_type for Inner"),
            "{rs}"
        );
        assert!(
            rs.contains("where T : root :: __bindgen_has_inner_type_related_type"),
            "{rs}"
        );
        assert!(
            rs.contains("< T as root :: __bindgen_has_inner_type_related_type > :: related_type"),
            "{rs}"
        );
        // Through a pointer, and through the `const` which the spelling
        // libclang gives such a type carries.
        assert!(
            rs.contains("pub ptr_ : * const < T as root :: __bindgen"),
            "{rs}"
        );
        // And through a function signature, which is the other way a member
        // can name one without naming it directly.
        assert!(
            rs.contains("pub struct ByCallback < T , > where T : root :: __bindgen"),
            "{rs}"
        );
        // The parameter is used, so it is not discarded and the instantiation
        // is of the template rather than of a blob.
        assert!(
            rs.contains("pub type Concrete = root :: ns :: Container <"),
            "{rs}"
        );
    }

    #[test]
    fn off_by_default_leaves_the_blob() {
        let rs = generate(false);
        assert!(!rs.contains("__bindgen_has_inner_type"), "{rs}");
    }
}

#[cfg(test)]
mod specialization_marker_tests {
    //! bindgen's specialization marker asked for alone, without the const or
    //! character-type options: its tuple still keeps apart what those would,
    //! or writes no marker.

    use super::bindgen;

    const HDR: &str = "
        template <class T> struct E {};
        void by_value(const E<int>&);
        void by_const(const E<const int>&);
        void by_pointer(const E<int*>&);
        void by_pointer_to_const(const E<const int*>&);
        void by_const_pointer(const E<int* const>&);
        void by_unsigned_short(const E<unsigned short>&);
        void by_volatile(const E<volatile int>&);
        void by_reference(const E<int&>&);
        void by_char16(const E<char16_t>&);
    ";

    fn tuple_of(rs: &str, function: &str) -> Option<String> {
        let start = rs.find(&format!("pub fn {function}"))?;
        let signature = &rs[start..start + rs[start..].find(';')?];
        let marker = signature.find("__bindgen_marker_Specialization")?;
        Some(signature[marker..].replace(' ', ""))
    }

    #[test]
    fn tuple_keeps_qualifiers_apart_on_its_own() {
        let rs = bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++14"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .use_specialization_newtype_wrapper(true)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string();
        let tuples: Vec<_> = [
            "by_value",
            "by_const",
            "by_pointer",
            "by_pointer_to_const",
            "by_const_pointer",
            "by_unsigned_short",
        ]
        .iter()
        .map(|f| tuple_of(&rs, f).unwrap_or_else(|| panic!("no marker for {f}: {rs}")))
        .collect();
        for (i, a) in tuples.iter().enumerate() {
            for b in &tuples[i + 1..] {
                assert_ne!(a, b, "{rs}");
            }
        }
        assert!(tuples[1].contains("__bindgen_marker_Const<"), "{rs}");
        // bindgen renders these as it renders another type: `volatile int` as
        // `int`, a reference as a pointer, and, without its own option,
        // `char16_t` as `u16`, which is what `unsigned short` is spelled back
        // as. None of them is marked.
        for f in ["by_volatile", "by_reference", "by_char16"] {
            assert!(rs.contains(&format!("pub fn {f}")), "{rs}");
            assert_eq!(tuple_of(&rs, f), None, "{rs}");
        }
    }
}

#[cfg(test)]
mod written_arguments_differ_tests {
    //! bindgen's mark on an instantiation written through an alias template
    //! which reorders, fixes or defaults the arguments of what it aliases.

    use super::bindgen;

    const HDR: &str = "
        template <class A, class B> struct E { A a; B b; };
        template <class T> struct W { T t; };
        template <class T, int N> struct A { T v[N]; };
        template <class... T> struct P { int n; };
        struct X {};
        struct Y {};
        typedef X XT;
        template <class A, class B> using Flip = E<B, A>;
        template <class T> using Fix = E<int, T>;
        template <class A, class B = X> using Dflt = E<B, A>;
        template <class A, class B> using Flip2 = Flip<A, B>;
        template <class T> using Same = E<T, T>;
        template <class T> using A3 = A<T, 3>;
        template <class... T> using PA = P<T...>;
        template <class T> struct One { T value; };
        template <class T, class Tag> using Tagged = One<T>;
        template <class A, class B> using Second = One<B>;
        void flip(const Flip<X, Y>&);
        void fix(const Fix<X>&);
        void dflt(const Dflt<Y>&);
        void flip2(const Flip2<X, Y>&);
        void nested(const W<Flip<X, Y>>&);
        void direct(const E<Y, X>&);
        void same(const Same<X>&);
        void typedef_arg(const E<XT, Y>&);
        void nttp(const W<A3<X>>&);
        void pack(const W<PA<int, char>>&);
        void tagged(const Tagged<int, double>&);
        void second(const Second<X, Y>&);
    ";

    fn generate(on: bool) -> String {
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++14"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .use_specialization_newtype_wrapper(on)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
    }

    fn signature<'a>(rs: &'a str, function: &str) -> &'a str {
        let start = rs
            .find(&format!("pub fn {function}"))
            .unwrap_or_else(|| panic!("no {function}: {rs}"));
        &rs[start..start + rs[start..].find(';').expect("a declaration ends")]
    }

    const MARK: &str = "__bindgen_marker_WrittenArgumentsDiffer";

    #[test]
    fn marks_only_arguments_which_differ() {
        let rs = generate(true);
        for f in ["flip", "fix", "dflt", "flip2", "nested", "second"] {
            assert!(signature(&rs, f).contains(MARK), "{f}: {rs}");
        }
        for f in ["direct", "same", "typedef_arg", "nttp", "pack", "tagged"] {
            assert!(!signature(&rs, f).contains(MARK), "{f}: {rs}");
        }
    }

    #[test]
    fn off_by_default() {
        assert!(!generate(false).contains(MARK));
    }
}

#[cfg(test)]
mod alias_written_arguments_naming_the_specialization_tests {
    //! An alias template whose arguments mention the class template
    //! specialization it stands for, which bindgen once built as its own
    //! argument and then recursed through without end.

    use super::bindgen;

    const HDR: &str = "
        template <class T> struct W { T t; };
        template <class T> using Id = T;
        template <class T> using Id2 = Id<T>;
        template <class T> struct RemoveRef { typedef T type; };
        template <class T> struct RemoveRef<T&> { typedef T type; };
        template <class T> using RemoveRefT = typename RemoveRef<T>::type;
        template <bool B, class T, class F> struct Cond { typedef T type; };
        template <class T, class F> struct Cond<false, T, F> { typedef F type; };
        template <bool B, class T, class F> using CondT = typename Cond<B, T, F>::type;
        template <class P> using First = typename P::first;
        template <class A, class B> struct Pair { typedef A first; A a; B b; };
        template <class T> using Wrap = W<T>;
        template <class T> struct V { T t; };
        template <class T> using ToW = W<int>;
        template <class T> using ToV = V<int>;
        typedef unsigned int Count;
        template <class T, class Tag> using Tagged = W<T>;
        using by_id = Id<W<int>>;
        using by_reference = RemoveRefT<const W<int>&>;
        using by_condition = CondT<true, W<int>, int>;
        using by_chain = Id2<W<int>>;
        using by_twice = Id<Id<W<int>>>;
        using by_member = First<Pair<W<int>, int>>;
        using inside = W<Id<W<int>>>;
        using by_dropped = ToW<ToV<W<int>>>;
        using wrapped = Wrap<int>;
        using tagged = Tagged<Count, W<Count>>;
        Id<W<int>> returned();
    ";

    fn generate() -> String {
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++14"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
            .split_whitespace()
            .collect()
    }

    #[test]
    fn is_the_specialization_it_names() {
        let rs = generate();
        let w_int = "root::W<::std::os::raw::c_int>";
        for alias in [
            "by_id",
            "by_reference",
            "by_condition",
            "by_chain",
            "by_twice",
            "by_member",
            "by_dropped",
            "wrapped",
        ] {
            assert!(
                rs.contains(&format!("pubtype{alias}={w_int};")),
                "{alias}: {rs}"
            );
        }
        assert!(
            rs.contains(&format!("pubtypeinside=root::W<{w_int}>;")),
            "{rs}"
        );
        assert!(rs.contains(&format!("pubfnreturned()->{w_int};")), "{rs}");
    }

    /// An argument the alias drops is not one the instantiation is written
    /// with, so the written spelling of the one it keeps stays.
    #[test]
    fn dropped_argument_keeps_the_written_spelling() {
        let rs = generate();
        assert!(rs.contains("pubtypetagged=root::W<root::Count>;"), "{rs}");
    }
}

#[cfg(test)]
mod function_signature_marker_tests {
    //! bindgen's marker on an instantiation whose only template argument is a
    //! function type, on both of the paths bindgen takes for one: where the
    //! instantiation is opaque, as `std::function` is on libc++ and libstdc++,
    //! and where it is named, as on MSVC's library. Fixture templates stand in
    //! for each library's, so this runs the same everywhere.

    use super::bindgen;

    const HDR: &str = "
        namespace std {
        inline namespace __lib {
        template <class F> class function;
        template <class R, class... A> class function<R(A...)> { void* p[4]; };
        }
        }
        namespace msvc { namespace std {
        template <class F> struct impl { struct type { void* p[8]; }; };
        template <class F> class function : public impl<F>::type {};
        } }
        namespace fk {
        template <class F> struct Plain { int x; };
        template <class F, class G> struct Two { int x; };
        struct Outer { template <class F> struct Inner { int x; }; };
        template <class T> using Alias = ::std::function<T>;
        using Handler = ::std::function<void(int)>;
        struct Item { int v; };
        // A definition taking it by value has C++ instantiate the partial
        // specialization, which bindgen cannot represent; a declaration alone
        // leaves the specialization uninstantiated and named.
        inline void by_value(::std::function<double(int, const Item&, Item*)> f) { (void)f; }
        void declared_only(::std::function<float(int)>);
        void by_cref(const ::std::function<void()>&);
        void via_typedef(Handler);
        void via_alias_template(Alias<void(int)>);
        void msvc_shape(msvc::std::function<void(int)>);
        void plain(Plain<void(int)>);
        void two(Two<void(int), void(int)>);
        void inner(Outer::Inner<void(int)>);
        void not_a_function(Plain<int>);
        void q_noexcept(Plain<void() noexcept>);
        void q_variadic(Plain<void(int, ...)>);
        void q_const(Plain<void() const>);
        void q_rvalue(Plain<void() &&>);
        ::std::function<int(int)> returned();
        using Int = int;
        void through_typedef(::std::function<Int(Int)>);
        struct Holder { ::std::function<void()> f; };
        }
    ";

    fn generate(marker: bool) -> String {
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++17"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .generate_inline_functions(true)
            .use_opaque_newtype_wrapper(true)
            .use_reference_newtype_wrapper(true)
            .use_function_signature_marker(marker)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
            .replace(' ', "")
    }

    /// The declaration of `function`, up to the `;` ending it.
    fn declaration<'a>(rs: &'a str, function: &str) -> &'a str {
        let start = rs
            .find(&format!("pubfn{function}("))
            .unwrap_or_else(|| panic!("no {function}: {rs}"));
        let mut depth = 0i32;
        let end = rs[start..]
            .char_indices()
            .find(|&(_, c)| {
                match c {
                    '[' | '(' => depth += 1,
                    ']' | ')' => depth -= 1,
                    _ => {}
                }
                c == ';' && depth == 0
            })
            .map(|(i, _)| i)
            .unwrap();
        &rs[start..start + end]
    }

    const MARKER: &str = "__bindgen_marker_FunctionSignature<";

    #[test]
    fn opaque_instantiation_is_marked_with_its_signature() {
        let rs = generate(true);
        let signature = "\"std::function\",\"\",\"double(int,constfk::Item&,fk::Item*)\",unsafeextern\"C\"fn(arg1:::std::os::raw::c_int,arg2:__bindgen_marker_Reference<*constroot::fk::Item>,arg3:*mutroot::fk::Item)->f64>";
        let by_value = declaration(&rs, "by_value");
        assert!(
            by_value.contains(&format!("{MARKER}__bindgen_marker_Opaque<"))
                && by_value.contains(signature),
            "{by_value}"
        );
        let declared_only = declaration(&rs, "declared_only");
        assert!(
            declared_only.contains(&format!(
                "{MARKER}root::std::function,\"std::function\",\"\",\"float(int)\",unsafeextern\"C\"fn(arg1:::std::os::raw::c_int)->f32>"
            )),
            "{declared_only}"
        );
        assert!(
            declaration(&rs, "by_cref").contains(&format!(
                "__bindgen_marker_Reference<*const{MARKER}__bindgen_marker_Opaque<"
            )),
            "{rs}"
        );
        assert!(
            declaration(&rs, "returned").contains(&format!("->{MARKER}")),
            "{rs}"
        );
        assert!(rs.contains(&format!("pubf:{MARKER}")), "{rs}");
    }

    #[test]
    fn named_instantiation_is_marked_the_same_way() {
        let rs = generate(true);
        let msvc = declaration(&rs, "msvc_shape");
        assert!(
            msvc.contains(&format!("{MARKER}root::msvc::std::function")),
            "{msvc}"
        );
        assert!(msvc.contains("\"msvc::std::function\""), "{msvc}");
        let plain = declaration(&rs, "plain");
        assert!(
            plain.contains(&format!(
                "{MARKER}root::fk::Plain,\"fk::Plain\",\"\",\"void(int)\",unsafeextern\"C\"fn("
            )),
            "{plain}"
        );
    }

    #[test]
    fn template_is_named_through_aliases() {
        let rs = generate(true);
        assert!(rs.contains(&format!("pubtypeHandler={MARKER}")), "{rs}");
        let decl = declaration(&rs, "via_alias_template");
        assert!(decl.contains("\"std::function\""), "{decl}");
    }

    #[test]
    fn canonical_function_type_is_spelled_through_typedefs() {
        let rs = generate(true);
        let decl = declaration(&rs, "through_typedef");
        assert!(
            decl.contains("\"std::function\",\"\",\"int(int)\","),
            "{decl}"
        );
    }

    #[test]
    fn qualifiers_are_listed() {
        let rs = generate(true);
        for (function, qualifiers) in [
            ("q_noexcept", "noexcept"),
            ("q_variadic", "variadic"),
            ("q_const", "const"),
            ("q_rvalue", "&&"),
        ] {
            let decl = declaration(&rs, function);
            assert!(
                decl.contains(&format!("\"fk::Plain\",\"{qualifiers}\"")),
                "{decl}"
            );
        }
    }

    #[test]
    fn only_a_single_function_type_argument_is_marked() {
        let rs = generate(true);
        for function in ["two", "not_a_function"] {
            assert!(!declaration(&rs, function).contains(MARKER), "{rs}");
        }
        // A member template has no namespace-scope name to give.
        assert!(
            declaration(&rs, "inner").contains(",\"\",\"\",\"void(int)\",unsafeextern"),
            "{rs}"
        );
    }

    #[test]
    fn off_by_default() {
        let rs = generate(false);
        assert!(!rs.contains("__bindgen_marker_FunctionSignature"), "{rs}");
    }
}

#[cfg(test)]
mod function_pointer_marker_tests {
    //! bindgen's marker on a pointer or reference to a function, and on a
    //! pointer to member function, written out and named by typedefs.

    use super::bindgen;

    const HDR: &str = "
        namespace fp {
        struct S { int f(int); };
        struct Node;
        enum class E : unsigned char { A };
        typedef int (*Transform)(int);
        using Alias = Transform;
        using AliasAlias = Alias;
        using F = int(int);
        using M = int (S::*)(int);
        using Factory = Transform (*)();
        using Observer = void (*)(Transform*);
        void pointer(int (*cb)(int));
        void reference(int (&cb)(int));
        void reference_to_type(F& f);
        void pointer_to_type(F* f);
        void member(M m);
        void by_typedef(Transform t);
        void by_alias_chain(AliasAlias t);
        void no_throw(void (*cb)() noexcept);
        void variadic(int (*cb)(int, ...));
        void array(Transform cbs[4]);
        void storage(Transform* cbs);
        void factory(Factory f);
        void observer(Observer o);
        void parts(E (*cb)(E, Node*, const char*));
        Transform returned();
        struct Holder { Transform t; };
        }
    ";

    fn generate(marker: bool) -> String {
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++17"])
            .enable_cxx_namespaces()
            .formatter(bindgen::Formatter::None)
            .use_opaque_newtype_wrapper(true)
            .use_reference_newtype_wrapper(true)
            .use_function_pointer_marker(marker)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
            .replace(' ', "")
    }

    /// The declaration of `function`, up to the `;` ending it.
    fn declaration<'a>(rs: &'a str, function: &str) -> &'a str {
        let start = rs
            .find(&format!("pubfn{function}("))
            .unwrap_or_else(|| panic!("no {function}: {rs}"));
        let end = rs[start..].find(';').unwrap();
        &rs[start..start + end]
    }

    const MARKER: &str = "__bindgen_marker_FunctionPointer<";

    /// What the marker says after the type it wraps, for `int(int)`.
    const INT_INT: &str = "unsafeextern\"C\"fn(arg1:::std::os::raw::c_int)->::std::os::raw::c_int";

    #[test]
    fn kind_is_reported() {
        let rs = generate(true);
        for (function, kind) in [
            ("pointer", "pointer"),
            ("reference", "reference"),
            ("reference_to_type", "reference"),
            ("pointer_to_type", "pointer"),
            ("member", "memberpointer"),
        ] {
            let decl = declaration(&rs, function);
            assert!(
                decl.contains(&format!("\"{kind}\",\"\",\"int(int)\",{INT_INT},")),
                "{decl}"
            );
        }
    }

    #[test]
    fn typedef_uses_carry_the_pointer_facts() {
        let rs = generate(true);
        for (function, path) in [
            ("by_typedef", "root::fp::Transform"),
            ("by_alias_chain", "root::fp::AliasAlias"),
        ] {
            let decl = declaration(&rs, function);
            assert!(
                decl.contains(&format!(
                    "{MARKER}{path},\"pointer\",\"\",\"int(int)\",{INT_INT},\"int(*)(int)\",\"int\",\"int\">"
                )),
                "{decl}"
            );
        }
        assert!(
            declaration(&rs, "returned").contains(&format!("->{MARKER}root::fp::Transform,")),
            "{rs}"
        );
        assert!(
            rs.contains(&format!("pubt:{MARKER}root::fp::Transform,")),
            "{rs}"
        );
    }

    #[test]
    fn qualifiers_are_listed() {
        let rs = generate(true);
        let decl = declaration(&rs, "no_throw");
        assert!(
            decl.contains(
                "\"pointer\",\"noexcept\",\"void()noexcept\",unsafeextern\"C\"fn(),\"void(*)()noexcept\",\"void\">"
            ),
            "{decl}"
        );
        let decl = declaration(&rs, "variadic");
        assert!(decl.contains("\"pointer\",\"variadic\","), "{decl}");
    }

    /// Whether each kind of exception specification is reported as
    /// `noexcept`, as one whose value is not known, or not at all. From C++17
    /// the canonical type carries it evaluated; before C++17 only an
    /// unconditional one is known, and a `noexcept(false)` from C++17 cannot
    /// be told from one before it.
    #[test]
    fn exception_specifications_are_told_apart() {
        const SPECIFICATIONS: &str = "
            void plain(void (*cb)() noexcept);
            void constant_true(void (*cb)() noexcept(true));
            void constant_false(void (*cb)() noexcept(false));
            void evaluated_true(void (*cb)() noexcept(sizeof(int) >= 2));
            void evaluated_false(void (*cb)() noexcept(sizeof(int) < 2));
            void dynamic_none(void (*cb)() throw());
            void (*returned())() noexcept(false);
        ";
        let qualifiers = |std: &str, function: &str| {
            let rs = bindgen::builder()
                .header_contents("test.hpp", SPECIFICATIONS)
                .clang_args(["-x", "c++", std])
                .formatter(bindgen::Formatter::None)
                .use_function_pointer_marker(true)
                .generate()
                .expect("bindgen cannot parse the test header")
                .to_string()
                .replace(' ', "");
            let decl = declaration(&rs, function).to_string();
            let after = decl
                .split("\"pointer\",\"")
                .nth(1)
                .unwrap_or_else(|| panic!("{decl}"));
            after[..after.find('"').unwrap()].to_string()
        };
        for (function, cpp14, cpp17) in [
            ("plain", "noexcept", "noexcept"),
            ("constant_true", "noexcept(computed)", "noexcept"),
            ("constant_false", "noexcept(computed)", "noexcept(computed)"),
            ("evaluated_true", "noexcept(computed)", "noexcept"),
            (
                "evaluated_false",
                "noexcept(computed)",
                "noexcept(computed)",
            ),
            ("dynamic_none", "noexcept", "noexcept"),
            ("returned", "noexcept(computed)", "noexcept(computed)"),
        ] {
            assert_eq!(qualifiers("-std=c++14", function), cpp14, "{function}");
            assert_eq!(qualifiers("-std=c++17", function), cpp17, "{function}");
        }
    }

    #[test]
    fn parts_are_spelled_canonically_and_qualified() {
        let rs = generate(true);
        let decl = declaration(&rs, "parts");
        assert!(
            decl.contains("\"fp::E\",\"fp::E\",\"fp::Node*\",\"constchar*\">"),
            "{decl}"
        );
    }

    #[test]
    fn a_pointer_to_a_function_pointer_is_marked_inside() {
        let rs = generate(true);
        for function in ["array", "storage"] {
            let decl = declaration(&rs, function);
            assert!(
                decl.contains(&format!("*mut{MARKER}root::fp::Transform,")),
                "{decl}"
            );
        }
        // The function type a marker carries keeps the markers inside it.
        let decl = declaration(&rs, "factory");
        assert!(
            decl.contains(&format!(
                "unsafeextern\"C\"fn()->{MARKER}root::fp::Transform,"
            )),
            "{decl}"
        );
        let decl = declaration(&rs, "observer");
        assert!(
            decl.contains(&format!("fn(arg1:*mut{MARKER}root::fp::Transform,")),
            "{decl}"
        );
    }

    #[test]
    fn off_by_default() {
        let rs = generate(false);
        assert!(!rs.contains("__bindgen_marker_FunctionPointer"), "{rs}");
        assert!(!rs.contains("__bindgen_marker_DataMemberPointer"), "{rs}");
    }

    /// A pointer to data member is an offset, written as a blob of its size
    /// wherever it appears.
    #[test]
    fn data_member_pointer_is_marked() {
        let rs = bindgen::builder()
            .header_contents(
                "test.hpp",
                "struct S { int v; };
                 using Offset = int S::*;
                 void take(int S::*m);
                 void by_alias(Offset m);
                 struct Holder { int S::*m; };",
            )
            .clang_args(["-x", "c++", "-std=c++17"])
            .formatter(bindgen::Formatter::None)
            .use_function_pointer_marker(true)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
            .replace(' ', "");
        for function in ["take", "by_alias"] {
            assert!(
                rs.contains(&format!(
                    "pubfn{function}(m:__bindgen_marker_DataMemberPointer<"
                )),
                "{rs}"
            );
        }
        assert!(rs.contains("\"intS::*\">"), "{rs}");
        assert!(
            rs.contains("pubm:__bindgen_marker_DataMemberPointer<"),
            "{rs}"
        );
    }
}

#[cfg(test)]
mod function_type_in_another_declaration_tests {
    //! A function type written out in another function's declaration is read
    //! from the type, not with that function's parameters.

    use super::bindgen;

    #[test]
    fn returned_function_types_have_their_own_parameters() {
        let rs = bindgen::builder()
            .header_contents(
                "test.hpp",
                "struct S { int (*method())(int); virtual int (*virtual_method())(int); };
                 int (*wider(int, int, int))(int);",
            )
            .clang_args(["-x", "c++", "-std=c++17"])
            .formatter(bindgen::Formatter::None)
            .use_specific_virtual_function_receiver(true)
            .generate()
            .expect("bindgen cannot parse the test header")
            .to_string()
            .replace(' ', "");
        let returned = "->::std::option::Option<unsafeextern\"C\"fn(arg1:::std::os::raw::c_int)->::std::os::raw::c_int>";
        for function in ["S_method", "S_virtual_method", "wider"] {
            let start = rs
                .find(&format!("pubfn{function}("))
                .unwrap_or_else(|| panic!("no {function}: {rs}"));
            let decl = &rs[start..start + rs[start..].find(';').unwrap()];
            assert!(decl.contains(returned), "{decl}");
        }
    }
}

#[cfg(test)]
mod default_argument_tests {
    //! How many trailing parameters bindgen says have a default argument,
    //! for parameters whose types hold expressions of their own.

    use super::bindgen;
    use super::bindgen::callbacks::{
        DiscoveredItem, DiscoveredItemId, ParseCallbacks, SourceLocation,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    const HDR: &str = "
        #define DEF = 7
        #define PARAM(n) int n = 3
        template <int N> struct Arr {};
        void array(int a[3]);
        void array_unnamed(int [3]);
        void pointer_to_function(int (*cb)(int x));
        void pointer_to_function_defaulted(int (*cb)(int) = nullptr);
        void decltype_comparison(decltype(1 > 0) x);
        void decltype_unnamed(decltype(1 > 0));
        void decltype_comma(decltype((1 > 0), 0) v);
        void decltype_comma_defaulted(decltype((1 > 0), 0) v = 0);
        int gx;
        void decltype_assignment(decltype((1 > 0), gx = 0) v);
        void parenthesized(int x = (1 > 0));
        void unnamed(int = 0);
        void through_a_macro(int x DEF);
        void macro_parameter(PARAM(q));
        void array_then_defaulted(int a[3], int b = 2);
        void template_argument(Arr<3> a);
        void template_argument_unnamed(Arr<3>);
        void template_argument_defaulted(Arr<(1 > 0)> a = Arr<1>());
        void two(int x = 1, int y = 2);
        void later(int);
        void later(int = 0);
        void accumulated(int, int);
        void accumulated(int, int = 1);
        void accumulated(int = 0, int);
        struct D { void out_of_line(int x); };
        void D::out_of_line(int x = 4) { (void)x; }
        struct C {
            C(int x, int y = g());
            void m(int z = h());
            static int g() { return 1; }
            static int h() { return 2; }
        };
    ";

    #[derive(Debug, Default)]
    struct Seen {
        names: HashMap<DiscoveredItemId, String>,
        defaults: HashMap<DiscoveredItemId, usize>,
    }

    #[derive(Debug)]
    struct Recorder(Arc<Mutex<Seen>>);

    impl ParseCallbacks for Recorder {
        fn new_item_found(
            &self,
            id: DiscoveredItemId,
            item: DiscoveredItem,
            _source_location: Option<&SourceLocation>,
        ) {
            if let DiscoveredItem::Function { final_name }
            | DiscoveredItem::Method { final_name, .. } = item
            {
                self.0.lock().unwrap().names.insert(id, final_name);
            }
        }

        fn denote_default_arguments(&self, id: DiscoveredItemId, count: usize) {
            self.0.lock().unwrap().defaults.insert(id, count);
        }
    }

    #[test]
    fn defaults_are_told_from_expressions_in_types() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        bindgen::builder()
            .header_contents("test.hpp", HDR)
            .clang_args(["-x", "c++", "-std=c++14"])
            .formatter(bindgen::Formatter::None)
            .parse_callbacks(Box::new(Recorder(seen.clone())))
            .generate()
            .expect("bindgen cannot parse the test header");
        let seen = seen.lock().unwrap();
        let reported: HashMap<&str, usize> = seen
            .names
            .iter()
            .map(|(id, name)| {
                (
                    name.as_str(),
                    seen.defaults.get(id).copied().unwrap_or_default(),
                )
            })
            .collect();
        for (function, defaults) in [
            ("array", 0),
            ("array_unnamed", 0),
            ("pointer_to_function", 0),
            ("pointer_to_function_defaulted", 1),
            ("decltype_comparison", 0),
            ("decltype_unnamed", 0),
            ("decltype_comma", 0),
            ("decltype_comma_defaulted", 1),
            ("decltype_assignment", 0),
            ("parenthesized", 1),
            ("unnamed", 1),
            ("through_a_macro", 1),
            ("macro_parameter", 1),
            ("array_then_defaulted", 1),
            ("template_argument", 0),
            ("template_argument_unnamed", 0),
            ("template_argument_defaulted", 1),
            ("two", 2),
            ("m", 1),
            ("new", 1),
            // Counted over every declaration, as C++ adds them up.
            ("later", 1),
            ("accumulated", 2),
            ("out_of_line", 1),
        ] {
            assert_eq!(
                reported.get(function),
                Some(&defaults),
                "{function}: {reported:?}"
            );
        }
    }
}

#[cfg(test)]
mod os_clang_args_tests {
    use super::{make_clang_args, os_clang_args};
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[test]
    fn same_arguments_as_make_clang_args() {
        let incs = [PathBuf::from("inc"), PathBuf::from("other")];
        let extra = ["-DX", "-std=c++17"];
        let os: Vec<OsString> = os_clang_args(&incs, &extra).collect();
        let text: Vec<OsString> = make_clang_args(&incs, &extra).map(OsString::from).collect();
        assert_eq!(os, text);
    }

    /// Only Unix can build a path which is not valid UTF-8 from bytes.
    #[cfg(unix)]
    #[test]
    fn keeps_an_include_directory_which_is_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = PathBuf::from(OsStr::from_bytes(b"/autocxx-inc-\xff"));
        let args: Vec<OsString> = os_clang_args(&[dir], &["-DX"]).collect();
        assert!(
            args.contains(&OsString::from(OsStr::from_bytes(b"-I/autocxx-inc-\xff"))),
            "{args:?}"
        );
        assert_eq!(args.last(), Some(&OsString::from("-DX")));
    }
}

#[cfg(test)]
mod preprocess_tests {
    use super::{
        failure_diagnostics, get_clang_path, preprocess, preprocess_with, run_preprocessor,
    };
    use std::path::Path;

    #[test]
    fn listing_is_written_as_clang_preprocesses_it() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        std::fs::write(dir.path().join("value.h"), "#define VALUE 7\n")
            .expect("the header can be written");
        let listing = dir.path().join("listing.h");
        std::fs::write(
            &listing,
            "#include \"value.h\"\nint value() { return VALUE; }\n",
        )
        .expect("the listing can be written");
        let out = dir.path().join("out.h");
        preprocess(&listing, &out, &[dir.path().to_path_buf()], &[])
            .expect("clang preprocesses the listing");
        let preprocessed = std::fs::read_to_string(&out).expect("the output can be read");
        assert!(preprocessed.contains("return 7;"), "{preprocessed}");
    }

    #[test]
    fn clang_which_cannot_be_run_is_named() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let err = preprocess_with(
            "autocxx-test-no-such-clang",
            Path::new("listing.h"),
            &dir.path().join("out.h"),
            &[],
            &[],
        )
        .expect_err("the program does not exist");
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let message = err.to_string();
        assert!(
            message.contains("could not run autocxx-test-no-such-clang to preprocess listing.h"),
            "{message}"
        );
        assert!(message.contains("CLANG_PATH"), "{message}");
        assert!(!dir.path().join("out.h").exists());
    }

    #[test]
    fn clang_which_fails_is_reported() {
        // The test harness refuses the preprocessor's flags and exits with
        // a failure, standing in for a clang which does the same.
        let failing = std::env::current_exe().expect("the test executable has a path");
        let failing = failing.to_str().expect("the test executable path is UTF-8");
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let err = preprocess_with(
            failing,
            Path::new("listing.h"),
            &dir.path().join("out.h"),
            &[],
            &[],
        )
        .expect_err("the program fails");
        let message = err.to_string();
        let (header, diagnostics) = message
            .split_once(":\n")
            .expect("the error carries the program's diagnostics");
        assert!(
            header.contains("could not preprocess listing.h"),
            "{message}"
        );
        assert!(diagnostics.contains('E'), "{message}");
        assert!(!dir.path().join("out.h").exists());
    }

    #[test]
    fn preprocessor_warnings_are_passed_on() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let listing = dir.path().join("listing.h");
        std::fs::write(&listing, "#warning careful\nint value = 7;\n")
            .expect("the listing can be written");
        let mut warnings = Vec::new();
        let preprocessed = run_preprocessor(&get_clang_path(), &listing, &[], &[], &mut warnings)
            .expect("a warning does not fail preprocessing");
        let preprocessed = String::from_utf8_lossy(&preprocessed);
        assert!(preprocessed.contains("int value = 7;"), "{preprocessed}");
        let warnings = String::from_utf8_lossy(&warnings);
        assert!(warnings.contains("careful"), "{warnings}");
    }

    #[test]
    fn failure_without_diagnostics_says_so() {
        assert_eq!(failure_diagnostics(b""), " and wrote no diagnostics.");
        assert_eq!(failure_diagnostics(b" \n"), " and wrote no diagnostics.");
        assert_eq!(failure_diagnostics(b"error: bad\r\n"), ":\nerror: bad");
    }
}

#[cfg(test)]
mod diagnostic_output_tests {
    use super::{
        write_diagnostic_output, DiagnosticOutputError, IncludeCppEngine, AUTOCXX_PREPROCESS,
    };
    use std::error::Error as _;
    use std::path::Path;
    use std::rc::Rc;

    const NO_CLANG: &str = "autocxx-test-no-such-clang";

    fn engine() -> IncludeCppEngine {
        let mac: syn::Macro = syn::parse_quote! {
            autocxx::include_cpp! { generate!("A") }
        };
        IncludeCppEngine::new_from_syn(mac, Rc::new(String::new())).expect("the block parses")
    }

    /// The names of the entries in `dir`.
    fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
        std::fs::read_dir(dir)
            .expect("the temporary directory can be listed")
            .map(|entry| entry.expect("the entry can be read").file_name())
            .collect()
    }

    #[test]
    fn preprocessed_header_reports_a_clang_which_cannot_run() {
        let err = engine()
            .preprocessed_header(NO_CLANG, "", &[], &[])
            .expect_err("the program does not exist");
        assert!(err.to_string().contains(NO_CLANG), "{err}");
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn failed_repro_case_leaves_an_existing_file_alone() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let path = dir.path().join("repro.json");
        std::fs::write(&path, b"an earlier reproduction").expect("the file can be written");
        let engine = engine();
        let err = write_diagnostic_output(super::AUTOCXX_REPRO_CASE, path.clone(), || {
            engine.repro_case(NO_CLANG, "", &[], &[])
        })
        .expect_err("the program does not exist");
        assert!(
            matches!(err, DiagnosticOutputError::Produce { .. }),
            "{err:?}"
        );
        assert_eq!(
            std::fs::read(&path).expect("the file is still there"),
            b"an earlier reproduction"
        );
        assert_eq!(entries(dir.path()), ["repro.json"]);
    }

    #[cfg(feature = "reproduction_case")]
    #[test]
    fn failed_repro_case_creates_no_file() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let engine = engine();
        let err = write_diagnostic_output(
            super::AUTOCXX_REPRO_CASE,
            dir.path().join("repro.json"),
            || engine.repro_case(NO_CLANG, "", &[], &[]),
        )
        .expect_err("the program does not exist");
        assert!(
            matches!(err, DiagnosticOutputError::Produce { .. }),
            "{err:?}"
        );
        assert_eq!(entries(dir.path()), [] as [&str; 0]);
    }

    #[test]
    fn output_replaces_the_file_once_complete() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let path = dir.path().join("pre.h");
        std::fs::write(&path, b"old").expect("the file can be written");
        let written =
            write_diagnostic_output(AUTOCXX_PREPROCESS, path.clone(), || Ok(b"new".to_vec()));
        assert!(written.is_ok(), "{written:?}");
        assert_eq!(std::fs::read(&path).expect("the file is there"), b"new");
        assert_eq!(entries(dir.path()), ["pre.h"]);
    }

    #[test]
    fn unwritable_output_is_reported_as_a_write() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let path = dir.path().join("missing").join("pre.h");
        let err = write_diagnostic_output(AUTOCXX_PREPROCESS, path.clone(), || Ok(b"new".to_vec()))
            .expect_err("the directory does not exist");
        assert!(
            matches!(err, DiagnosticOutputError::Write { .. }),
            "{err:?}"
        );
        let message = err.to_string();
        assert!(
            message.starts_with(&format!(
                "could not write {}, the file AUTOCXX_PREPROCESS names: ",
                path.display()
            )),
            "{message}"
        );
        assert!(err.source().is_some());
    }

    #[test]
    fn failure_to_produce_is_reported_as_such() {
        let dir = tempfile::tempdir().expect("a temporary directory can be created");
        let path = dir.path().join("pre.h");
        let err = write_diagnostic_output(AUTOCXX_PREPROCESS, path.clone(), || {
            Err(std::io::Error::other("clang failed"))
        })
        .expect_err("nothing was produced");
        assert_eq!(
            err.to_string(),
            format!(
                "could not produce the contents of {}, the file AUTOCXX_PREPROCESS names: clang failed",
                path.display()
            )
        );
        assert!(err.source().is_some());
    }
}

#[cfg(test)]
mod generation_stack_tests {
    use super::on_generation_stack;

    /// A panic on the switched stack reaches the caller with its payload.
    #[test]
    fn a_panic_reaches_the_caller_unchanged() {
        let payload = std::panic::catch_unwind(|| {
            on_generation_stack(|| std::panic::panic_any(String::from("generation failed")));
        })
        .expect_err("the panic propagated");
        assert_eq!(
            payload.downcast_ref::<String>().map(String::as_str),
            Some("generation failed")
        );
    }

    /// Called with less than the red zone left, `f` still gets the red zone.
    #[test]
    fn the_red_zone_is_available() {
        let remaining = on_generation_stack(stacker::remaining_stack);
        assert!(remaining.is_some_and(|remaining| remaining >= super::GENERATION_RED_ZONE));
    }
}

#[cfg(test)]
mod parse_only_tests {
    use super::{CppBuildable, CppCodegenOptions, IncludeCppEngine};

    /// A `parse_only!` block has no C++ to generate, and asking for it is
    /// what every builder does with every block it finds.
    #[test]
    fn parse_only_block_generates_no_cpp() {
        let engine: IncludeCppEngine =
            syn::parse_str("#include \"unused.h\" parse_only!()").expect("the block parses");
        let cpp = engine
            .generate_h_and_cxx(&CppCodegenOptions::default())
            .expect("there is no C++ to fail on");
        assert!(cpp.0.is_empty());
        assert_eq!(engine.include_dirs().count(), 0);
    }
}
