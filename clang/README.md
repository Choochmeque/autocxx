# autocxx-clang

A proof of concept of a second C++ frontend for autocxx.

A standalone Clang tool, the extractor, reads a C++ header and answers with a
typed graph of what the header declares. This crate runs the tool and owns the
graph. A separate comparer checks the graph fact by fact against what the
engine reads from bindgen today.

Nothing in the default build uses this code. Generated bindings do not change.

## Parts

| Path | What it is |
|---|---|
| `clang/extractor/` | The extractor: a C++17 program on Clang's LibTooling |
| `clang/src/` | The crate `autocxx-clang`: runs the extractor, checks its answer and exposes the graph |
| `engine/src/conversion/parity_facts.rs` | The engine's observer: writes the facts the engine read from bindgen. Off by default |
| `integration-tests/src/lib.rs` | The engine-only mode: a fixture stops once the engine has generated its code |
| `tools/clang-parity/` | The comparer |

## Reading order

1. `clang/tests/snapshots/acceptance__brief.snap`: the text dump of the graph
   for a ten-line header. The fastest way to see what the graph holds.
2. `clang/src/model.rs`: the graph, called IR-1. This is the contract.
3. `clang/src/request.rs`: what a caller can ask for.
4. `clang/extractor/src/extract.cpp`: how the facts are read from Clang.
5. `engine/src/conversion/parity_facts.rs`: what the engine reports about itself.
6. `tools/clang-parity/src/facts.rs`: how the two sides are brought to one form.

Generated files, safe to skip: `clang/tests/responses/`, every `snapshots/`
directory, `tools/clang-parity/tests/saved/` and `Cargo.lock`.

## The graph (IR-1)

The extractor reads one JSON request on stdin and writes one JSON answer on
stdout. The crate decodes the answer into typed Rust values.

- Flat tables that refer to each other by id: declarations, types, overload
  sets, files.
- Types are structured: one row per level with its own qualifiers and a shape
  (`builtin`, `named`, `pointer`, `lvalue_reference`, `rvalue_reference`,
  `member_pointer`, `array`, `function`, `extension`, `dependent`,
  `unsupported`). The written spelling is kept beside the structure.
- Records carry layout, fields, bases, special member slots and inherited
  members as C++ lookup sees them.
- Every yes-or-no fact can also be unresolved. A list that was not asked for
  is distinct from an empty one.
- The same request gives the same bytes, in any order of the selected names.
- The protocol number is checked first. The format is internal and carries no
  stability promise.

`TranslationUnit::dump()` prints the graph as text, one block per declaration.

## Build the extractor

The extractor needs an installed LLVM 21 or 22 with its CMake packages.
Building the Rust workspace needs no LLVM.

```sh
cmake -S clang/extractor -B <build dir> -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_PREFIX_PATH=<LLVM prefix>
cmake --build <build dir> --parallel 4
export AUTOCXX_CLANG_PATH=<build dir>/autocxx-clang
```

With Homebrew on macOS the LLVM prefix is `/opt/homebrew/opt/llvm`. The
official LLVM archives for macOS, Linux and Windows need a few extra steps:
see [docs/extractor.md](docs/extractor.md#building).

The crate finds the extractor through the path the caller gives or through
`AUTOCXX_CLANG_PATH`. It searches nowhere else and downloads nothing.

## Use the crate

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

## Tests

```sh
cargo test -p autocxx-clang -p autocxx-clang-parity
```

- Tests that use a fake extractor always run.
- Tests that need the real extractor run when `AUTOCXX_CLANG_PATH` is set.
  Without it they print that they were not run and show as ignored.

## Compare with the bindgen path

Two steps: capture what the engine read, then compare.

```sh
# Capture. The engine writes its facts and the exact input it gave bindgen.
AUTOCXX_TEST_ENGINE_ONLY=1 AUTOCXX_CLANG_PARITY=<records file> \
  cargo test -p autocxx-integration-tests --test integration_tests [filter]

# Compare. The last argument is the number of extractor processes to run at once.
cargo run -p autocxx-clang-parity -- <records file> <out dir> 4
```

`AUTOCXX_TEST_ENGINE_ONLY` stops each fixture once the engine has generated
its code, so no fixture is compiled. All fixtures take about 45 minutes this
way. Give a test-name filter to try a few first. Delete the records file
before a new capture: records are appended.

### Output

| File | Contents |
|---|---|
| `summary.tsv` | One row per fact group with the count of each verdict. Below it the units by status and the facts that are absent by design, each with its reason |
| `findings.tsv` | One row per fact that is not `same`: unit, verdict and both values as JSON |
| `units.tsv` | One row per translation unit with its status |

Verdicts:

| Verdict | Meaning |
|---|---|
| `same` | Both sides report the fact with the same value |
| `differs` | Both sides report it with different values |
| `engine_only`, `clang_only` | One side reports it |
| `absent_by_design` | One side cannot have this fact. Not a failure |
| `engine_refused` | The engine declined to bind the declaration or a `block!` directive keeps it out |
| `not_selected` | One side reported a declaration that nothing selected |

## Known problems

- The extractor crashes on a function template whose return type is a deduced
  `auto`. Two fixtures that select about 1,900 names hit this on macOS.
- On one fixture the extractor stops with a fatal error after completing
  standard-library specializations that have no definition. The client reports
  that answer as an invalid graph instead of as the fatal error.
- Both extractor defects reproduce on LLVM 22, on macOS ARM64 and Linux
  ARM64.
- Clang 22 prints unnamed classes and lambdas by new names, such as
  `(unnamed struct)` and `(lambda)`. The graph takes these names from Clang,
  so it needs its own spelling for them to stay the same across LLVM
  versions.
- On Windows `tool.resource_dir` is reported with `/` for the build default
  and with `\` for the directory found beside the executable.
- A selected name that contains `<`, such as `std::operator<`, is taken for an
  instantiation request.
- A header included by an absolute path outside the include directories is
  not captured.
- The comparer does not yet translate names selected by `subclass!` and
  `concrete!`, specializations named by a typedef, nested classes of
  specializations, anonymous enums and unions. It does not pair `__va_list`
  with `std::__va_list` on Linux ARM64.
- The cross-compilation `--target` that bindgen adds on its own is not passed
  to the extractor.
- The extractor is built and run against LLVM 21 and 22 on macOS ARM64 and
  against LLVM 22 on Linux ARM64 (Ubuntu 25.10) and Windows 11 ARM64. The
  full comparison ran on macOS and Linux. Windows ran a sample of six name
  filters.
- Not verified: x86_64 hosts, a Windows machine without Visual Studio, a
  Linux program that does not need the host's libstdc++.
- Not yet shown: that generated output is byte-identical with the observer on
  and off.
- No CI job builds the extractor on any host.

## Documentation

| Document | Contents |
|---|---|
| [docs/overview.md](docs/overview.md) | The problem, the parts and how they fit together |
| [docs/ir1.md](docs/ir1.md) | The IR-1 model: every type, field and value |
| [docs/protocol.md](docs/protocol.md) | The request and response on the wire, exit codes and errors |
| [docs/extractor.md](docs/extractor.md) | How the C++ extractor works, how to build and run it |
| [docs/client.md](docs/client.md) | The Rust client crate, its API, errors and tests |
| [docs/comparison.md](docs/comparison.md) | The capture, the comparer, fact groups and verdicts |
| [docs/results.md](docs/results.md) | The full comparison run and what its differences are |
| [docs/limits-and-next.md](docs/limits-and-next.md) | Known limits, unverified points, open questions, next steps |
