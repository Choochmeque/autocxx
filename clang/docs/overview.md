# autocxx-clang: overview

autocxx-clang is a proof of concept of a second C++ frontend for autocxx. A
standalone Clang tool reads a header and answers with a typed graph of what
the header declares. This graph is called IR-1. A comparer checks IR-1 fact by
fact against what the engine reads from bindgen today.

## Contents

- [The problem](#the-problem)
- [Architecture](#architecture)
- [What the proof of concept contains](#what-the-proof-of-concept-contains)
- [What it does not contain](#what-it-does-not-contain)
- [Documents](#documents)
- [Glossary](#glossary)

## The problem

autocxx reads C++ through a patched copy of bindgen. The engine asks bindgen to
emit Rust, parses that Rust with `syn` and combines it with data from parse
callbacks. At the revision the design brief examined, the patch directory held
141 patch files. An audit classified them by what they change:

| Class | Count | What the patch does |
|---|---|---|
| FACT | 90 | Carries a fact to the engine |
| EMIT | 21 | Changes the Rust text bindgen writes for a record |
| FIX | 18 | Fixes a bindgen bug |
| BOTH | 8 | Carries a fact and adds generated items |
| SELECT | 4 | Changes what bindgen visits |

The engine also reads emitted names as facts: `__bindgen_padding*`,
`_address`, `vtable_`, `_bindgen_opaque_blob`, `__bindgen_bases`,
`__BindgenUnionField` and `__bindgen_ty_`.

Facts reach the engine through three channels:

1. 18 kinds of marker types written into the Rust output and read back by path.
2. 57 `denote_*` callbacks in `engine/src/parse_callbacks.rs`.
3. bindgen's Rust output itself: struct fields, padding, bitfield units,
   unions, enums, derives and `#[repr]`. About 9,000 lines of bindgen code
   generation stand behind this channel.

An inventory of 192 facts the engine consumes was checked against three ways
to read C++ from Clang:

| Source | Available | Partly available | Not available | Unknown |
|---|---|---|---|---|
| Clang C++ API (LibTooling) | 185 | 5 | 2 | 0 |
| libclang C interface | 123 | 42 | 26 | 1 |
| Clang JSON AST dump | 106 | 52 | 34 | 0 |

Seven facts are not fully available even through the C++ API, because the
parser drops them before the AST exists: unknown attributes, plain `//`
comments, attributes as written, macro values, which header owns a macro, doc
comments attached to nothing and the bitfield storage unit. They need the
token level (`Lexer`, `PPCallbacks`).

Some facts only exist while Sema is alive. Implicit special members need
`Sema::ForceDeclarationOfImplicitMembers`. Their exception specifications need
`Sema::ResolveExceptionSpec`. A specialization nobody wrote needs an
instantiation. The engine re-implements the special member rules by hand in
`engine/src/conversion/analysis/fun/implicit_constructors.rs`. It gets
instantiations through a second bindgen pass over synthetic C++, measured at
60 to 90 per cent extra time.

A LibTooling program was chosen for three reasons. It reaches the C++ API and
Sema. It isolates Clang crashes in its own process. It keeps LLVM linking out
of the Rust build.

The brief recorded one timing on a selected header: 364 ms wall time, of which
322 ms parsing and 4.2 ms extraction, 115 MB peak memory, a 204 KB response and
42 declarations. On the same input `autocxx-gen` took 4.22 s, of which the
bindgen pass took 3.93 s. These numbers were not measured again for these
documents.

## Architecture

```mermaid
flowchart LR
    H["header, include dirs, clang args"]
    subgraph today["bindgen path (today)"]
        B["patched bindgen<br/>libclang"] --> R["Rust output, markers,<br/>parse callbacks"]
        R --> E["engine analysis<br/>(parse phase)"]
        E --> O["observer<br/>parity_facts.rs"]
    end
    subgraph new["extractor path (proof of concept)"]
        Q["Request<br/>autocxx-clang crate"] -->|"JSON on stdin"| X["autocxx-clang<br/>extractor, LibTooling"]
        X -->|"JSON on stdout"| V["decode and validate"]
        V --> G["IR-1 graph<br/>TranslationUnit"]
    end
    H --> B
    O -->|"records file (TSV)"| C["comparer<br/>autocxx-clang-parity"]
    C -->|"same header text and args"| Q
    G --> C
    C --> T["summary.tsv<br/>findings.tsv<br/>units.tsv"]
```

The bindgen path runs as part of the integration tests. The engine observer
writes what the engine read, together with the exact header text and Clang
arguments bindgen parsed. The comparer reads those records, sends the same
input to the extractor through the crate and compares both answers.

| Part | Path | Role |
|---|---|---|
| Extractor | [`clang/extractor/`](../extractor/) | C++17 LibTooling program. One JSON request on stdin, one JSON response on stdout |
| Client crate | [`clang/src/`](../src/) | `autocxx-clang`: finds and runs the extractor, validates the response, owns the IR-1 graph |
| Engine observer | [`engine/src/conversion/parity_facts.rs`](../../engine/src/conversion/parity_facts.rs) | Writes the facts the engine read from bindgen when `AUTOCXX_CLANG_PARITY` names a file |
| Inherited-name rows | [`engine/src/conversion/analysis/fun/parity_inherited.rs`](../../engine/src/conversion/analysis/fun/parity_inherited.rs) | The engine's answer for names a class has through its bases |
| Engine-only test mode | [`integration-tests/src/lib.rs`](../../integration-tests/src/lib.rs) | `AUTOCXX_TEST_ENGINE_ONLY` stops each fixture after code generation |
| Comparer | [`tools/clang-parity/`](../../tools/clang-parity/) | `autocxx-clang-parity`: brings both sides to one form and gives each fact a verdict |

Nothing in the default build uses this code. Generated bindings do not change.
The engine gained one dependency change: `serde_json` is no longer optional in
[`engine/Cargo.toml`](../../engine/Cargo.toml).

## What the proof of concept contains

- An extractor that resolves selectors with Sema's qualified lookup, follows
  the declarations and types the selection uses and reports them as flat
  tables with ids. See [extractor.md](extractor.md).
- Sema work driven by the request: implicit members are declared, exception
  specifications are resolved, specializations are completed and requested
  instantiations are made. All of it runs before facts are read. The result is
  reported only from a pass in which nothing changed.
- Macro and constant evaluation through synthetic lines appended to the main
  file.
- A versioned protocol with strict decoding on both sides. See
  [protocol.md](protocol.md).
- A Rust crate that runs the extractor under a deadline, kills its process
  group or job object and checks every id of the response. See
  [client.md](client.md).
- A typed graph with three-way answers for yes-or-no facts. See
  [ir1.md](ir1.md).
- An engine observer, an engine-only test mode and a comparer that ran over
  every integration fixture on macOS ARM64 and Linux ARM64. See
  [comparison.md](comparison.md) and
  [results.md](results.md).

## What it does not contain

- The engine does not read IR-1. Bindings are still generated from bindgen.
- There is no record writer and no aligned byte-array storage for non-POD
  classes in this branch.
- No CI job builds the extractor or runs the comparison.
- No x86_64 host is verified. The extractor was built and run against
  LLVM 21.1.8 and 22.1.8 on macOS ARM64 and against LLVM 22.1.8 on Linux
  ARM64 (Ubuntu 25.10) and Windows 11 ARM64. On Windows only a sample of the
  fixtures went through the comparer.
- There is no installation or download of the extractor. The crate finds it
  only through a path the caller passes or `AUTOCXX_CLANG_PATH`.
- No token-level channel exists. Plain comments, unknown attributes as written
  and bitfield storage units are not reported.
- There is no persistent session. Each request is one process and one parse.

The full list with open questions is in
[limits-and-next.md](limits-and-next.md).

## Documents

| Document | Contents |
|---|---|
| [overview.md](overview.md) | This page |
| [ir1.md](ir1.md) | Reference of the IR-1 graph: every type and field |
| [protocol.md](protocol.md) | Request and response format, exit codes, streams |
| [extractor.md](extractor.md) | How the extractor works, file by file |
| [client.md](client.md) | The `autocxx-clang` crate: API, process handling, validation |
| [comparison.md](comparison.md) | Capture, records, comparer, verdicts, output files |
| [results.md](results.md) | The full comparison run and what its differences are |
| [limits-and-next.md](limits-and-next.md) | Known limits, unverified points, open questions, next steps |

## Glossary

| Term | Meaning |
|---|---|
| IR-1 | The graph the extractor reports and the crate owns: declarations, types, overload sets, files, selectors, instantiations, constants, macros and diagnostics. Defined in [`clang/src/model.rs`](../src/model.rs) |
| Extractor | The C++ program `autocxx-clang` built from [`clang/extractor/`](../extractor/) |
| Client | The Rust crate `autocxx-clang` in [`clang/src/`](../src/) |
| Request | One JSON object on the extractor's stdin. Built in Rust by `Request` |
| Response | One JSON object on the extractor's stdout |
| Selector | A qualified C++ name the request asks for, such as `ns::Widget`. Resolved by Sema's qualified lookup |
| Instantiation | A type spelling the request asks the extractor to make complete, such as `std::vector<int>` |
| Constant | A macro or variable name the request asks the extractor to evaluate |
| Closure | Which declarations the extractor reports in full. `selected`: the selection, its members and everything outside system headers. `reachable`: everything reached |
| Full / reference | A declaration reported with all its facts, or only with its identity |
| Requirement | What a record's uses need: `declaration` (a name) or `layout` (a complete type) |
| Completion | How a record came to have, or not to have, the layout its uses need |
| Pass | One walk over the request and its closure. The extractor repeats passes until one changes nothing |
| Settled state | A pass in which no Sema action ran and Clang reported no AST change |
| Unit | One translation unit: one bindgen parse on the engine side, one extractor request on the comparison side. Its id is `<process id>-<counter>` |
| Observer | The engine code that writes records when `AUTOCXX_CLANG_PARITY` names a file |
| Records file | The TSV file the observer appends to. One line per record |
| Engine-only mode | `AUTOCXX_TEST_ENGINE_ONLY` set: an integration fixture returns after code generation. Nothing is compiled or run |
| Comparer | The program `autocxx-clang-parity` in [`tools/clang-parity/`](../../tools/clang-parity/) |
| Entity | One compared item, keyed by a text both sides can write, such as `record ns::A` or `fn ns::f(i32)` |
| Fact | One named value of an entity, such as `record.size` |
| Verdict | The comparer's judgement of one fact: `same`, `differs`, `engine_only`, `clang_only`, `absent_by_design`, `engine_refused` or `not_selected` |
| Fact group | The report row a fact is counted under, such as `layout` or `signature` |
| Three-way answer | `Answer::Yes`, `Answer::No` or `Answer::Unresolved`. `Unresolved` is never a negative answer |
