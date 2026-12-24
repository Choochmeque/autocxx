# The autocxx-clang crate

The crate `autocxx-clang` finds the extractor, runs it once per request under
a deadline and turns its response into a checked IR-1 graph. Every failure
comes back as one `Error` variant. This page covers the public API, process
handling, the decoding and validation steps in order and how the crate is
tested.

## Contents

- [Public API](#public-api)
- [Finding the extractor](#finding-the-extractor)
- [Building a request](#building-a-request)
- [Running the extractor](#running-the-extractor)
- [Decoding and validation](#decoding-and-validation)
- [Errors](#errors)
- [Saved responses](#saved-responses)
- [The text dump](#the-text-dump)
- [Tests](#tests)

## Public API

[`clang/src/lib.rs`](../src/lib.rs) exports:

| Item | Kind | From |
|---|---|---|
| `Clang` | struct | [`request.rs`](../src/request.rs) |
| `Request` | struct | `request.rs` |
| `Closure` | enum | `request.rs` |
| `Executable` | struct | [`executable.rs`](../src/executable.rs) |
| `EXECUTABLE_ENV` | `&str` constant, `"AUTOCXX_CLANG_PATH"` | `executable.rs` |
| `Error`, `Refusal`, `ExecutableSource` | enums | [`error.rs`](../src/error.rs) |
| `TranslationUnit` | struct | [`model.rs`](../src/model.rs) |
| `DependencyMode` | enum | `model.rs` |
| `Dump` | struct | [`dump.rs`](../src/dump.rs) |
| `PROTOCOL` | `u32` constant, 1 | [`wire.rs`](../src/wire.rs) |
| `model` | public module | Every IR-1 type. See [ir1.md](ir1.md) |

The crate is `publish = false`. Its dependencies are `serde`, `serde_json`,
`thiserror` and `process-wrap` 11.1 with the features `std`,
`process-group`, `job-object` and `kill-on-drop`. Building it needs no LLVM.

A minimal use:

```rust
use autocxx_clang::{Clang, Executable, Request};

let clang = Clang::new(Executable::locate(None)?);
let unit = clang.extract(
    &Request::header_contents("a.h", "struct A { int x; };")
        .arg("-std=c++17")
        .select("A"),
)?;
print!("{}", unit.dump());
```

## Finding the extractor

`Executable::locate(path: Option<&Path>) -> Result<Executable, Error>`:

1. A path the caller passes wins.
2. Otherwise the value of `AUTOCXX_CLANG_PATH`. An empty value names nothing.
3. Nothing else is searched. Nothing is downloaded.

The named path must be a file when it is located. Errors:
`Error::NoExecutable` when nothing names one and
`Error::ExecutableNotFound { path, named_by }` when the file does not exist.

| Method | Returns |
|---|---|
| `Executable::from_env(Option<OsString>)` | The same rule for a given value of the variable |
| `path(&self) -> &Path` | The path |
| `source(&self) -> ExecutableSource` | `Caller` or `Environment` |
| `version(&self, timeout) -> Result<ToolInfo, Error>` | Runs `<exe> version`. A non-zero exit is `Crashed`. Then the protocol probe, then a strict parse |

`ExecutableSource::Caller` is described as `the caller` in messages,
`Environment` as `AUTOCXX_CLANG_PATH`.

## Building a request

`Request` is a builder. Every method takes `self` and returns `Self`.

| Method | Effect | Default |
|---|---|---|
| `Request::header(path)` | An on-disk header | |
| `Request::header_contents(name, contents)` | A header in memory, named `name` for includes and diagnostics | |
| `file(name, contents)` | Another file the parse sees in memory, in front of the disk | None |
| `working_dir(dir)` | Directory relative paths resolve against | The extractor's current directory |
| `arg(a)`, `args(iter)` | Clang arguments, in order | None |
| `select(name)` | A selector | None |
| `instantiate(spelling)` | A type to complete | None |
| `constant(name)` | A macro or variable to evaluate | None |
| `closure(Closure)` | `Closure::Selected` or `Closure::Reachable` | `Selected` |
| `dependencies(DependencyMode)` | `None`, `Paths` or `IncludeEdges` | `Paths` |
| `resource_dir(dir)` | Clang's builtin headers | The extractor's choice |
| `timing(bool)` | Ask for the timing line | `false` |
| `allow_partial()` | Return a `partial` graph as `Ok` | Off: `Error::Partial` |
| `allow_unmatched()` | Return a graph with unmatched selectors as `Ok` | Off: `Error::UnmatchedSelectors` |
| `protocol_for_testing(u64)` | Send another protocol number. Hidden from the documentation | 1 |

The extractor adds only `-fsyntax-only`, `-x c++`,
`-fno-delayed-template-parsing`, `-std=c++17` when no standard is named and
the resource directory. The caller passes everything else: include paths,
defines, the target and the sysroot.

The request is written with `serde_json`. A path that is not UTF-8 fails with
`Error::InvalidRequest` before anything runs.

## Running the extractor

`Clang`:

| Item | Meaning |
|---|---|
| `Clang::new(exe)` | With the default deadline |
| `Clang::DEFAULT_TIMEOUT` | 120 s |
| `timeout(self, Duration) -> Self` | Another deadline |
| `executable(&self) -> &Executable` | The executable |
| `extract(&self, &Request) -> Result<TranslationUnit, Error>` | One run, decoded and checked |
| `response_bytes(&self, &Request) -> Result<Vec<u8>, Error>` | One run, the raw stdout bytes only. Used to save responses |

`process::run` in [`clang/src/process.rs`](../src/process.rs) does one
exchange:

1. Spawns the executable with all three standard streams piped. On unix it
   is the leader of a new process group (`ProcessGroup::leader`). On Windows
   it is in a job object with kill-on-drop. A spawn error of kind `NotFound`
   becomes `ExecutableNotFound`. Others become `Spawn { path, error }`.
2. One thread writes the request to stdin and closes it. A broken pipe is not
   an error: a child that exits without reading has its answer in its exit
   status and output.
3. One thread each reads stdout and stderr to the end.
4. The main thread polls for exit every 5 ms until the deadline.
5. After the exit it waits, until the same deadline, for all three pipe
   threads.
6. stderr is decoded as UTF-8 with replacement.

The deadline covers the whole exchange: writing the request, the child's
exit and reading every pipe.

Timeouts:

- The child has not exited at the deadline: the process group or job is
  killed and the result is `Error::Timeout(timeout)`.
- The child has exited but a pipe is still open at the deadline: something
  the child started still holds it. The group is killed and the result is
  `Error::Timeout(timeout)`.

### The reused-pid guard

After the leader is reaped and its group is empty, the group id is free.
macOS hands freed ids out again at once, so a later group kill could reach an
unrelated process. `Running` therefore records `reaped`. Its `Drop` kills only
while the leader is not reaped. The explicit kill after a reap happens only
while a pipe is still held, which means a member of the group is alive and
the group is still this one. A kill that fails with `InvalidInput`, because
the process exited between the deadline and the kill, is not an error.

On Windows the job object is a handle that is closed with the child. That
kills whatever is left in it.

On Windows 11 ARM64 the deadline kills the job and everything in it. Measured
with the fake extractor and a 2 s deadline:

| Test | What happened |
|---|---|
| `hang_is_killed` | The 60 s sleeper is gone at 2.2 s |
| `grandchild_holding_pipes` | The grandchild that holds the pipes for 20 s is gone at 2.2 s |
| `unread_large_request` | The sleeper that never reads 8 MB of input is gone at 2.4 s |

No fake process and no temporary directory is left after the tests. A
temporary directory cannot be deleted while a process still runs from it, so
no grandchild survives.

## Decoding and validation

`extract` decodes the output in this order. The first failing step decides
the error.

1. **Exit code.** It must be 0 or 2. Any other code, or a signal, is
   `Error::Crashed { code, stderr }`. `code` is `None` for a signal.
2. **Protocol probe.** A lenient parse reads only `protocol`. Not JSON is
   `MalformedResponse`. Another number is
   `ProtocolMismatch { expected: 1, found }`.
3. **Strict parse.** Every wire struct uses `deny_unknown_fields`. An unknown
   key, a missing key or a wrong type is `MalformedResponse`. A three-way
   answer must be `true`, `false` or `null`. A missing key is an error, not
   `null`.
4. **Status and exit code agree.** `error` with exit 2, the others with
   exit 0. Otherwise `MalformedResponse` with
   `exit code <N> does not match the response status`.
5. **Refusal.** For status `error`, the first entry of `errors` decides:

   | Code | Result |
   |---|---|
   | `driver_error` | `Error::Driver(lines)` |
   | `fatal_error` | `Error::Fatal(lines)` |
   | `bad_request` | `Refused { refusal: BadRequest, message }` |
   | `protocol_mismatch` | `Refused { refusal: ProtocolMismatch, message }` |
   | `input_not_found` | `Refused { refusal: InputNotFound, message }` |
   | `no_ast` | `Refused { refusal: NoAst, message }` |
   | `unstable_state` | `Refused { refusal: UnstableState, message }` |
   | `clang_errors` | `MalformedResponse`: an error response cannot report a partial parse |
   | No entry | `MalformedResponse`: `an error response names no error` |

   For `driver_error` and `fatal_error` the file table and the diagnostics are
   converted and every error diagnostic is rendered as
   `file:line:col: level: message`. The conversion checks ids against a
   table with files and prefixes only and zero declarations. A diagnostic
   attributed to a declaration therefore fails this check. See
   [results.md](results.md#extractor-defect-a-fatal-error-during-extraction).
6. **Timing.** When the request asked for it, the stderr line with prefix
   `autocxx-clang-timing ` is read. A missing or unreadable line is
   `MalformedResponse`.
7. **Graph.** For `ok` and `partial`:
   - `target` must be present: `an answered response names no target`.
   - Declarations are converted. Row `i` must carry id `i`. Every id is
     checked against its table. Parent chains must end.
   - Overload sets are converted the same way.
   - Every function names a set that lists it. Every set member is a function
     that names that set.
   - For every record: each inherited member's `declaring_class` and
     `using_in` are full records. A field, static field or enumerator
     position exists in its holder. Every declaration of a special member
     slot is in the record's `methods`.
   - Then files, dependencies, selectors, instantiations, constants, macros,
     invalid declarations, diagnostics and types.
   - Type rows: row `i` must carry id `i`. Every component and the canonical
     row must come before the row itself.
   - A `defaults` count must not exceed the argument count.
   - An integral template argument value must parse as `i128`.
8. **Policy.** Unmatched selectors give `Error::UnmatchedSelectors` unless
   `allow_unmatched` was set. Then a `partial` status gives `Error::Partial`
   unless `allow_partial` was set. Both carry the graph.

Not checked by the client: that `special_members` is present exactly when
`implicit_members_declared` is true. The model documents that invariant. The
extractor sets both from one condition.

Messages of `InvalidGraph`, all from
[`clang/src/convert.rs`](../src/convert.rs):

| Message | Check |
|---|---|
| `<what> id <N> is out of range (<L> rows)` | An id outside its table. `<what>` is `decl`, `type`, `file`, `prefix` or `overload set` |
| `<what> row <R> carries id <N>` | A row out of place |
| `the parents of decl <N> form a cycle` | A parent chain longer than the table |
| `type <R> is built from type <C>, which does not precede it` | Type row order |
| `<N> trailing defaults in a list of <L> arguments` | A `defaults` count too large |
| `template argument value <V> is not an integer` | An integral value that is not an `i128` |
| `decl <N> names overload set <S>, which does not list it` | Overload set link |
| `overload set <S> lists decl <N>, which is not in it` | Overload set link back |
| `decl <N> inherits <name> from a decl that is not a full record` | Inherited member owner |
| `decl <N> inherits <name> through a using-declaration outside a full record` | `using_in` |
| `decl <N> inherits <name> at a position its holder does not have` | Member position |
| `decl <N> names special member <M>, which is not its method` | Special slot |

## Errors

`Error` is `#[non_exhaustive]`. The messages come from `thiserror`.

| Variant | Fields | Message | When |
|---|---|---|---|
| `NoExecutable` | | `no autocxx-clang executable: pass its path or set AUTOCXX_CLANG_PATH` | Nothing names an executable |
| `ExecutableNotFound` | `path: PathBuf`, `named_by: ExecutableSource` | `<path> (named by <source>) does not exist` | The named file is missing, at locate or at spawn |
| `Spawn` | `path: PathBuf`, `error: io::Error` | `cannot start <path>: <error>` | Any other spawn failure |
| `InvalidRequest` | `String` | `the request cannot be sent: <reason>` | A non-UTF-8 path or a serialisation failure |
| `Io` | `io::Error` | `cannot talk to the extractor: <error>` | A pipe or wait failure |
| `Timeout` | `Duration` | `the extractor did not finish in <duration>` | The deadline passed |
| `Crashed` | `code: Option<i32>`, `stderr: String` | `the extractor exited with code <N>: <stderr>` or `the extractor was killed by a signal: <stderr>` | Exit code other than 0 and 2 |
| `MalformedResponse` | `reason: String`, `stderr: String` | `the extractor's response is malformed: <reason>` | Not JSON, wrong keys or types, inconsistent status, missing timing |
| `ProtocolMismatch` | `expected: u32`, `found: u32` | `the extractor speaks protocol <found>, this crate <expected>` | The response or version output speaks another protocol |
| `InvalidGraph` | `reason: String` | `invalid graph: <reason>` | A validation check failed |
| `Driver` | `Vec<String>` | `the compiler driver failed:` and the lines | `driver_error` |
| `Fatal` | `Vec<String>` | `the parse stopped at a fatal error:` and the lines | `fatal_error` |
| `Refused` | `refusal: Refusal`, `message: String` | `the extractor refused the request (<refusal>): <message>` | Any other refusal |
| `UnmatchedSelectors` | `selectors: Vec<String>`, `unit: Box<TranslationUnit>` | `selectors matched nothing: <a; b>` | Each entry is `<selector>: <reason>` |
| `Partial` | `Box<TranslationUnit>` | `Clang reported errors; <N> declarations are unreliable` | `partial` without `allow_partial` |

`Refusal` is `#[non_exhaustive]`: `BadRequest`, `ProtocolMismatch`,
`InputNotFound`, `NoAst`, `UnstableState`.

The protocol mismatch message names both versions. It does not name the
executable's path.

## Saved responses

`TranslationUnit::from_response(bytes)` decodes saved stdout bytes, as
`response_bytes` returns them. It runs steps 2, 3, 5 and 7 above. It skips
what a saved response does not carry: the exit code check, the timing and the
request's permissions. A `partial` graph or unmatched selectors come back as
`Ok`.

The comparer's offline tests and the crate's process tests read saved
responses this way. Examples are in
[`clang/tests/responses/`](../tests/responses/).

## The text dump

`TranslationUnit::dump()` and `Dump(&unit)` print the graph as text. The
format is shown in [ir1.md](ir1.md#the-text-dump).

## Tests

```sh
cargo test -p autocxx-clang -p autocxx-clang-parity
```

| Test target | Harness | Needs the extractor | Contents |
|---|---|---|---|
| `tests/process.rs` | `libtest-mimic` | No | 38 tests against fake extractors |
| `tests/acceptance.rs` | `libtest-mimic` | Yes | 21 tests against the real extractor |
| `tools/clang-parity` unit tests | standard | No | 22 tests of the comparer |
| `tools/clang-parity/tests/offline.rs` | standard | No | Saved records and responses |
| `tools/clang-parity/tests/end_to_end.rs` | `libtest-mimic` | Yes | 8 tests from engine run to verdict |

### Fake extractors

`tests/process.rs` runs its own test binary as the extractor. A `Fake` makes
a temporary directory and links the test binary into it under the name
`fake-extractor`: a symbolic link on unix, a hard link or a copy on Windows.
The comment in the test gives the reason for the symbolic link: macOS kills a
process now and then when several hard links to one fresh binary start at
once.

At start, the binary checks the name it was started by. Under
`fake-extractor` it reads `fake-extractor.script` beside it and runs one
operation per line:

| Operation | Effect |
|---|---|
| `read` | Read stdin to the end |
| `record <path>` | Write what was read to a file |
| `stdout <path>` | Copy a file to stdout |
| `stderr <text>` | Write a line to stderr |
| `sleep <seconds>` | Sleep |
| `abort` | `std::process::abort()` |
| `linger <seconds>` | Start a grandchild that inherits every pipe and sleeps. The grandchild is the same binary with `AUTOCXX_CLANG_FAKE_LINGER` set |
| `exit <code>` | The exit code at the end |

`{dir}` in a script stands for the fake's directory.

The 38 tests:

| Area | Tests |
|---|---|
| Finding the executable | `missing_binary_from_caller`, `missing_binary_from_environment`, `empty_environment_names_nothing`, `binary_removed_after_locate` |
| Process handling | `hang_is_killed`, `grandchild_holding_pipes`, `grandchild_ends_in_time`, `unread_large_request`, `crash_is_reported`, `unknown_exit_code` |
| Strict decoding | `garbage_output`, `protocol_mismatch`, `unknown_kind_is_rejected`, `unknown_key_is_rejected`, `missing_answer_is_not_unresolved`, `status_and_exit_code_disagree`, `requested_timing_missing` |
| Graph checks | `dangling_type_id`, `dangling_file_id`, `parent_cycle`, `inherited_references`, `slots_and_defaults_checked`, `type_built_from_later_row`, `overload_set_disagrees` |
| Refusals and policy | `driver_error`, `fatal_error`, `refused_request`, `partial_needs_permission`, `unmatched_needs_permission` |
| Request and results | `timing_travels_on_stderr`, `request_as_sent`, `dependencies_missing_and_empty`, `include_edges`, `version_query`, `graph_is_typed`, `saved_response` |
| Dump | `dump_brief`, `dump_edges` |

### Tests that need the real extractor

`tests/acceptance.rs` calls `Executable::locate(None)` once. When that fails
it prints `acceptance tests not run: <error>` and marks every test ignored.
`tests/end_to_end.rs` does the same with the line
`end-to-end parity tests not run: …`. So without `AUTOCXX_CLANG_PATH` the
suite passes with these tests shown as ignored.

The acceptance tests parse for `x86_64-unknown-linux-gnu` where the result
must not depend on the host. On macOS they add `-isysroot` from
`xcrun --show-sdk-path` where host headers are needed. Their fixtures are in
[`clang/tests/fixtures/`](../tests/fixtures/) and their snapshots in
[`clang/tests/snapshots/`](../tests/snapshots/).

The 21 acceptance tests: `version_and_protocol`,
`box1_table_after_child_exit`, `box1_implicit_members`,
`box2_graph_integrity_and_boundaries`,
`box3_in_memory_header_with_relative_include`, `box3_bad_inputs`,
`sema_alive_requests`, `determinism`, `completeness_behind_a_pointer`,
`completeness_by_value_in_both_orders`, `failed_completion_stays_local`,
`sema_work_before_facts`, `recovery`, `dependency_modes`,
`every_inclusion_is_an_edge`, `file_ids_from_hashed_tables`,
`request_numbers_and_keys`, `inherited_members`, `template_defaults`,
`special_member_slots` and `dump_snapshots`.

Measured for these documents:

| Host and LLVM | Without `AUTOCXX_CLANG_PATH` | With `AUTOCXX_CLANG_PATH` |
|---|---|---|
| macOS ARM64, LLVM 21.1.8 | process 38 passed. acceptance 21 ignored. comparer unit 22 passed. offline 1 passed. end-to-end 8 ignored | process 38 passed. acceptance 21 passed. comparer unit 22 passed. offline 1 passed. end-to-end 8 passed |
| macOS ARM64, LLVM 22.1.8 | Not run | The same |
| Linux ARM64 (Ubuntu 25.10), LLVM 22.1.8 | Not run | The same |
| Windows 11 ARM64, LLVM 22.1.8 | The same as on macOS | The same |

The acceptance snapshots match on every host and with both LLVM versions.
