# Integration of autocxx-clang and retirement of bindgen

Revision 1, a proposal. Nothing in it is decided except the items under
[Already decided](#already-decided).

## Contents

- [Summary](#summary)
- [Where the engine depends on bindgen today](#where-the-engine-depends-on-bindgen-today)
- [Target architecture](#target-architecture)
- [The interface](#the-interface)
- [Migration stages](#migration-stages)
- [Storage and records](#storage-and-records)
- [Templates, instantiations and completeness](#templates-instantiations-and-completeness)
- [Build integration and distribution](#build-integration-and-distribution)
- [What gets deleted](#what-gets-deleted)
- [Pitfalls](#pitfalls)
- [Decisions needed](#decisions-needed)

## Summary

The engine gets a second frontend. It reads IR-1 from the autocxx-clang
extractor and produces the same parse result that the bindgen frontend
produces today. Everything after parsing stays one code path. Bindgen remains
the default until the Clang frontend passes the whole integration suite on
every CI host. Then the default flips. Then bindgen, its fork and its patches
are deleted.

The proposal rests on four rules.

- **One seam.** The two frontends meet at the engine's parse result, the list
  of APIs that analysis starts from. There is no trait over individual facts
  and no conversion of bindgen output into IR-1.
- **One frontend per translation unit.** A unit is parsed by bindgen or by the
  extractor, never by both. No fact store ever has two sources of truth in a
  build that generates code.
- **The seam is made neutral on main first.** Every place where the parse
  result carries bindgen's own output is replaced by a structured fact before
  the Clang frontend needs it. This keeps the branch small and each step
  reviewable.
- **Proof is mechanical.** Each stage is proven by the integration suite under
  the Clang frontend, by fingerprints of generated output across the two
  frontends and by the parity comparer for facts.

Six decisions are needed before the work can be ordered. They are listed in
[Decisions needed](#decisions-needed).

## Where the engine depends on bindgen today

The engine depends on bindgen through four channels, and one of them reaches
all the way into the generated code. The numbers below are counted on this
branch.

### Bindgen as a dependency

- Bindgen 0.73.2 is a git submodule. `engine/build.rs` applies 141 patch files
  to it, about 20,000 changed lines, and mounts the result as a module of the
  engine.
- The engine depends on `clang-sys` directly for one purpose: finding the C++
  standard library search paths.
- No other workspace crate depends on bindgen or libclang. The build and
  command-line crates only forward the `runtime` and `static` features.

### The four channels

| Channel | What flows through it | Where it is read | Size |
|---|---|---|---|
| 1. Rust items | Bindgen's output as text, parsed again with `syn`: structs, newtype enums, aliases, functions in extern blocks, constants, statics, the `root::` module tree | `parse/parse_bindgen.rs`, `parse/parse_foreign_mod.rs` | about 2,400 lines |
| 2. Marker types | C++ facts encoded as fake Rust types inside those items, such as `__bindgen_marker_CppName`, `Const`, `Reference`, `Specialization`, `FunctionSignature`, `Opaque`. About 20 kinds, all added by patches | `parse/specializations.rs`, `parse/function_signatures.rs`, `parse/anonymous_namespaces.rs`, `clang_type_text.rs` | about 8,600 lines |
| 3. Callbacks | About 70 patched `denote_*` callbacks beside the item stream: C++ names, namespaces, bases, access, layout, special members, virtual and final, exception specifications, operators, default arguments, using-declarations, attributes, linkage | `parse_callbacks.rs` | about 4,600 lines |
| 4. Generated code | The whole module that bindgen wrote is kept, rewritten in place and emitted as `mod bindgen` in the user's output: `#[repr(C)]` structs, bitfield units, union wrappers, enums, extern declarations, constants | `codegen_rs/bindgen_sanitizer.rs`, `codegen_rs/tidy.rs` | about 4,500 lines |

Channels 1 to 3 are input. A second frontend can replace them by producing
the same parse result. Channel 4 is different: bindgen's text is part of the
product. It is the reason the parse result is not neutral today, and removing
it is the first part of the migration.

### Text that is pasted into the header for bindgen

The engine adds its own C++ to what bindgen parses: a prelude of known types,
a probe for the C++ standard, layout probes, probes for `iterable!` and
typedefs for `concrete!`. The answers come back through channels 1 to 3 under
names the engine invented. Each of these becomes a request item to the
extractor.

### What IR-1 already carries

| Fact group | In IR-1 | Gap |
|---|---|---|
| Records, fields, bases, layout | Yes | Bitfield storage units are not modelled. The record writer does not need them: it works from bit offsets and widths |
| Functions, methods, parameters, overload sets | Yes | The text of a default argument is not carried, only that one exists |
| Special members and implicit constructors | Yes | None. Clang is right in 417 rows where the engine's own analysis is wrong |
| Virtual, pure, override, final, abstract | Yes | None |
| Enums, aliases, namespaces, nested types, access | Yes | None |
| Templates and instantiations | Yes | Member function templates are listed by name only |
| Constants and macros | Yes | None |
| Function pointers and calling conventions | Yes | None |
| Exception specifications | Yes | None. More precise than bindgen |
| Using-declarations and inherited members | Yes | A using-declaration at namespace scope is visible only through the selector that matched it |
| Attributes | Partly | Known attributes by spelling. An unknown attribute as written is not carried |
| Operators and conversions | Yes | None |
| Linkage, storage class, `thread_local` | No | To add. The engine reads them today through a callback |
| Comments | Partly | Documentation comments yes. Plain `//` comments no |

Three additions to IR-1 follow from this table: linkage and storage facts,
default argument text and unknown attributes as written. Each is a protocol
change and is made before the reader that needs it. See [ir1.md](ir1.md) for
the model as it stands.

### Public surface that names bindgen or libclang

- **API:** `Error::Bindgen` and the re-exported `BindgenError`,
  `Builder::extra_clang_args`, `make_clang_args`, `get_clang_path`.
- **Cargo features:** `runtime` and `static`, which select how libclang is
  linked.
- **Environment:** `BINDGEN_EXTRA_CLANG_ARGS` with its per-target variants and
  `LIBCLANG_PATH`.
- **Book and README:** the libclang install steps, the submodule clone, the
  advice to try plain bindgen first when reporting a bug and the patch
  workflow for contributors.

## Target architecture

Two frontends produce one parse result and nothing after it knows which one
ran.

```text
                    Directives and C++ headers
                               |
              +----------------+----------------+
              |                                 |
      Bindgen frontend                   Clang frontend
  (default today, deleted           (new, selected by a builder
     in the last stage)                     setting)
              |                                 |
  Patched bindgen, in process       Extractor, its own process
  libclang parses, bindgen          Clang 22 answers one request
  writes Rust items                 with IR-1
              |                                 |
      Bindgen reader                      IR-1 reader
  re-parses items, markers          checks the graph, builds
  and callbacks                     the parse result
              |                                 |
              +----------------+----------------+
                               |
              Parse result: one neutral list of APIs
                 (the only thing analysis reads)
                               |
                    Analysis, one code path
     type model, class graph, instantiation index, name index
                               |
                 +-------------+-------------+
                 |                           |
            Rust writer                 C++ writer
   cxx bridge, records, storage   wrapper functions and glue
```

The parity comparer reads facts from both frontends. It never feeds a writer.

The extractor is a separate executable built on Clang 22. The client crate
starts it once per translation unit, sends one JSON request and reads one
JSON response, the IR-1 graph. The IR-1 reader validates the graph and builds
the same list of APIs that the bindgen reader builds. Analysis and both
writers are shared.

| Part | Lives in | Role |
|---|---|---|
| Extractor | `clang/extractor`, C++17 | Parses the headers, instantiates what is requested and reports declarations, types, layouts and diagnostics. See [extractor.md](extractor.md) |
| Client | the `autocxx-clang` crate | Finds and runs the extractor with a deadline, decodes and validates IR-1. See [client.md](client.md) |
| IR-1 reader | the engine, new | Turns the graph into the parse result. The only engine module that sees IR-1 types |
| Bindgen reader | the engine, existing parse modules | Turns bindgen's items, markers and callbacks into the same parse result. Deleted in the last stage |
| Request builder | the engine, new in stage 4 | States what the unit needs: selectors, instantiations, layouts and constants |

## The interface

The recommendation is the engine's own parse result as the interface, with
two readers that fill it. It is the smallest interface that already exists:
every analysis pass starts from it and none of them calls bindgen.

| Option | Mechanism | What it costs | Verdict |
|---|---|---|---|
| A. Fact trait | A trait with one implementation over bindgen output and one over IR-1. Analysis passes ask the trait | Every pass is rewritten to ask through the trait. The trait has to be designed for both sources before either is understood well | No |
| B. IR-1 everywhere | Bindgen output is converted into IR-1. The engine reads only IR-1 | The converter must recover facts bindgen does not carry. All of that work is thrown away when bindgen goes | No |
| C. Per-fact mix | The engine reads some facts from IR-1 and the rest from bindgen in the same unit | Two sources of truth per unit. Every join between them needs a name translation that can be wrong | No |
| D. Parse result as the seam | A second reader turns IR-1 into the parse result. One switch picks the reader for the whole unit | The parse result must stop carrying bindgen's own output first. That work is useful by itself | Recommended |

Option D only works if the parse result is neutral. Today it is not: it
carries Rust items that bindgen wrote, Rust types that bindgen chose and
names in bindgen's flattened form. The first migration stages remove them one
at a time on main, with bindgen still the only frontend. Each removal is a
refactor that the fingerprint proof can check.

The switch is one setting on the builder with an environment override for
tests. It selects the frontend for the whole build. It is not a cargo
feature, because features are unified across a dependency graph and two
crates in one build could then disagree.

The parity comparer stays as it is. It remains the tool that compares facts.
It never feeds the code generator.

## Migration stages

The migration is eight stages in a fixed order. Stages 2 to 4 happen on main
with bindgen as the only frontend and change no input source. Stage 5 adds
the second frontend. Stages 6 to 8 retire the first.

| # | Stage | What moves | What it replaces | Proof that it is done |
|---|---|---|---|---|
| 1 | Extractor ready | The extractor and the client crate get a CI job on three hosts | Nothing in the engine | The full comparison has no failed unit except documented capture gaps. The CI job builds the extractor and runs the client's tests |
| 2 | The engine writes all generated Rust | Enums, constants and extern declarations first. Then non-POD storage as byte arrays. Then the record writer for POD types | Channel 4: the emitted `mod bindgen`, the sanitizer and the tidy pass | Layout assertions on both sides for every type. Fingerprints change only where a definition changed and each class of change is listed |
| 3 | The parse result becomes neutral | Types are stored as structure, not as Rust types with markers. Names are stored as C++ identity, not as bindgen's flattened names. Facts from callbacks move into the API they describe. Analyses that only compensate for what bindgen cannot tell move into the bindgen reader | The marker decoding spread through analysis and the side tables keyed by bindgen names | A refactor: no existing test changes and fingerprints are identical |
| 4 | Requests replace pasted probes | The engine states what it needs as a list of selectors, instantiations, layouts and constants. The bindgen reader lowers that list to pasted C++ as today | Probe and typedef text built in several places | A refactor: fingerprints are identical |
| 5 | The Clang frontend | An IR-1 reader fills the parse result. A builder setting selects it. A checked-in list names the tests that pass under it. A CI job runs that list on three hosts and the list may only grow | Nothing yet. Bindgen stays the default | The list equals the whole suite. Fingerprints across the two frontends differ only in classes that are listed with the C++ rule that makes Clang right |
| 6 | Distribution | Release archives for six hosts, the install command, the cache lookup and the version check | The requirement that users install libclang | A clean machine without any LLVM builds the examples after one install command |
| 7 | The default flips | The Clang frontend is the default. Bindgen stays selectable for one release | The default only | A release ships with the new default. Issues filed against it are resolved or listed |
| 8 | Bindgen is deleted | See [What gets deleted](#what-gets-deleted) | Channels 1 to 3 and the dependency itself | The suite passes on every CI host with no bindgen in the tree |

### Why this order

- Stage 2 is first because channel 4 is the only dependence a second frontend
  cannot imitate. It also has value alone: it ends a class of defects that
  come from rewriting bindgen's text.
- Stage 3 before stage 5 keeps the IR-1 reader small. A reader that had to
  produce marker types and flattened names would rebuild bindgen's dialect
  and then be rewritten.
- Stages 3 and 4 are refactors, so they can merge continuously and keep the
  difference between main and this branch small.
- Stage 5 never needs a flag day. The list of passing tests shows the
  remaining distance as a number at every moment.

### Stores on main that stage 3 builds on

Each of these stores has one builder today. After stage 3 that builder reads
the neutral parse result and never a marker.

| Store | What stage 3 still needs |
|---|---|
| Structured type model | A builder path from structure, so that parsing of printed type text stays inside the bindgen reader |
| Entity identity | All name comparisons on identity |
| Name index | The remaining naming sites moved in |
| Instantiation index | Keys by identity instead of spelling |
| Class graph | Parse-time walks moved onto it and one answer type for every query |

### Additions to IR-1 before stage 5

Linkage and storage class of functions and variables, the text of default
arguments and unknown attributes as written. Each raises the protocol number.

## Storage and records

The engine stops emitting the module that bindgen wrote and writes every
generated definition itself. Type definitions are the hard part of that and
they are written from layout facts. This is the largest single dependence on
bindgen's output and it is removed on main, before the Clang frontend
exists, with bindgen's layout as the source.

Two storage forms cover every bound type.

| Kind of type | Rust form | Facts needed | What it replaces |
|---|---|---|---|
| Non-POD class | An aligned byte array of the size Clang reports, private, with a marker that removes `Unpin`, `Send` and `Sync` | Size and alignment | Bindgen's opaque or field-by-field struct for the same class |
| POD record | A `#[repr(C)]` struct the engine writes field by field | Offset, type and qualifiers per field, bitfield runs, base as leading field, size, data size, alignment, pack | Bindgen's struct text copied into the output |

### Rules for the byte-array form

- Only concrete types get one. A class template has one size per
  instantiation, so storage is written per instantiation.
- Every byte-array type gets a size assertion and an alignment assertion on
  both sides, Rust and C++. A size smaller than Clang's is a write past the
  end when Rust allocates the object.
- Field access on a non-POD class goes through generated accessors only. No
  Rust field is ever exposed for it.

### Rules for the record writer

- It transcribes Clang's layout. It does not re-derive it: fields in offset
  order, explicit private padding where offsets leave a hole, `align` and
  `packed` only when the record has them.
- A bitfield run becomes one byte array of the run's size plus generated
  accessors that shift and mask.
- A record with a shape the writer does not handle is not refused as a
  whole. It falls back to the byte-array form with accessors, which is
  always correct.
- Shapes that fall back at first: unions, virtual bases, vtable pointers,
  anonymous members, `[[no_unique_address]]`, `long double` fields and
  flexible arrays.

### What changes for users

A type requested with `generate_pod!` that falls back keeps its by-value
moves and its accessors but loses public Rust fields. The refusal note says
which member caused it. Types that are plain today stay plain.

### Proof

Layout assertions on both sides for every type in the suite. Compile-fail
tests for unintended `Unpin`, `Send` and `Sync`. A test that destruction runs
exactly once for each storage form. Fingerprints show which generated
definitions changed and each change is listed in the change that makes it.

## Templates, instantiations and completeness

The extractor instantiates exactly what the engine asks for and reports each
request's outcome. This replaces the engine's present technique of pasting
typedefs and probe code into the header text so that bindgen sees an
instantiation.

### The request

A request to the extractor carries three lists: selectors, instantiations and
constants. See [protocol.md](protocol.md).

| Engine need today | How bindgen is made to serve it | With the extractor |
|---|---|---|
| `generate!` of a name | An allowlist pattern | A selector. Its status says matched, unmatched or ambiguous |
| `concrete!` of a specialization | A typedef pasted into the header, then found again by name | An instantiation request with the spelling the user wrote. The answer carries the type or the reason it failed |
| Members of an instantiated base | Marker patches that annotate what bindgen saw | The specialization's own record in the graph, with its bases and members |
| Layout of a type used by value | Bindgen's layout for whatever it happened to complete | The engine marks each use as needing layout or declaration only. The extractor completes a type only when a use needs layout |
| A constant's value | Parsed from bindgen's Rust constant | A constant request, evaluated by Clang |

### Rules

- A type with no visible definition is an incomplete node. It is never an
  error.
- A completion that really fails, such as a `static_assert` inside the
  instantiation, is reported for that request only. The unit goes on and the
  engine refuses just the items that need the failed type.
- On a partial response the engine binds a declaration only if every type it
  refers to is valid, followed transitively. The check lives in the engine's
  reader, because the reader already walks each declaration's types to build
  the parse result.
- One round trip per unit is the goal. Where analysis discovers a need late,
  such as the concrete element type of a container, the engine sends a
  second request for that unit. The count of round trips per unit is
  measured and reported by the test harness.

### What this removes

The marker patches for specialization arguments, the pasted typedef text, the
re-parse of C++ definitions inside the engine and the checks that compare a
printed Clang type against its structure. The engine's structured type model
stays. Its builder changes from parsing text that Clang printed to reading
the type rows of the graph.

## Build integration and distribution

A user's build must find one extractor executable that matches the crate
version, without a network access during `cargo build` and without an LLVM
installation. Today the equivalent requirement is a libclang that bindgen can
load.

### How the engine finds the extractor

The lookup order is fixed and each step is explicit.

1. A path set on the builder.
2. The `AUTOCXX_CLANG_PATH` environment variable.
3. An installed copy in a per-user cache, keyed by crate version and host
   triple.
4. Nothing found: the build stops with a message that names the three ways
   above and the install command.

A build script never downloads. An install command,
`cargo autocxx-clang install`, fetches the release archive for the host,
checks its digest against one compiled into the crate and unpacks it into the
cache. Packagers and offline users build the extractor from source against
LLVM 22 and use step 1 or 2.

### Version agreement

The client and the extractor are released together. The client sends its
protocol number. The extractor refuses another protocol and the client's
message names both versions and the executable's path. The cache key contains
the crate version, so two projects on different autocxx versions do not share
an extractor.

### Hosts

| Host | Extractor build | State |
|---|---|---|
| macOS ARM64 | Official LLVM 22 static libraries | Builds, tests pass, full comparison run |
| Linux ARM64 | Official LLVM 22 static libraries, GCC or Clang | Builds, tests pass, full comparison run |
| Windows ARM64 | clang-cl with LLVM 22 | Builds, tests pass, sample comparison run |
| Linux x86_64, Windows x86_64, macOS x86_64 | | Not built yet |
| musl hosts | | Open. A glibc binary does not run there |

The release archive holds the executable and Clang's builtin headers.
Measured size is 8 to 10 MB per host with `xz`. That is over what a crate on
crates.io may reasonably carry for six hosts, which is why the archive is
fetched by the install command and not shipped inside the crate.

### What users pass today and what happens to it

| Today | With the extractor |
|---|---|
| `LIBCLANG_PATH`, `LLVM_CONFIG_PATH`, `CLANG_PATH` | Not read. The extractor carries its own Clang |
| Extra clang arguments on the builder and `BINDGEN_EXTRA_CLANG_ARGS` | Builder arguments are passed to the extractor unchanged. The environment variable is read under a new name and the old name is still honoured for one release |
| Target for cross builds | Passed explicitly from cargo's `TARGET`. The extractor never guesses it |
| The standard library and SDK headers | Found the way Clang's driver finds them for the target. On Windows this needs an installed Visual Studio or SDK, as today |
| docs.rs builds | No change in kind: binding generation needs C++ headers and does not run on docs.rs today either |

### Continuous integration

One job per supported host builds the extractor from source, runs the
client's tests against it and publishes the executable as a build artifact.
The integration test jobs for the Clang frontend download that artifact
instead of building LLVM tooling themselves.

## What gets deleted

Retiring bindgen removes about 20,000 lines of patches and roughly 15,000 to
20,000 of the engine's 44,000 lines. Analysis and the two code writers stay.

| What | Where | Size | Deleted in stage |
|---|---|---|---|
| Rewriting of bindgen's generated module | `codegen_rs/bindgen_sanitizer.rs`, `codegen_rs/tidy.rs` | about 4,500 lines | 2 |
| Marker decoding outside the reader | parts of `parse/specializations.rs`, `parse/function_signatures.rs` and their users | part of about 8,600 lines | 3, the rest in 8 |
| Probe and typedef text builders | `iterable_probe.rs`, `concrete_probe.rs`, layout probes | | 4 lowers them into the reader, 8 deletes them |
| The bindgen reader | `parse/parse_bindgen.rs`, `parse/parse_foreign_mod.rs`, `parse/anonymous_namespaces.rs`, `parse/shadowed_types.rs` | about 4,500 lines | 8 |
| The callbacks | `parse_callbacks.rs` | about 4,600 lines | 8 |
| Printed-type-text reading | `clang_type_text.rs` and its corpus | about 1,900 lines | 8 |
| Bindgen configuration and target selection | the builder setup in `lib.rs`, `clang_target.rs` | about 1,100 lines | 8 |
| The dependency | the submodule, 141 patches, the patch applier in `build.rs`, the patch checker tool, the vendored copy for publishing and its licence note | about 20,000 patched lines | 8 |
| `clang-sys` | `engine/Cargo.toml` and the search-path code | | 8 |
| The parity observer and comparer | `parity_facts.rs`, `tools/clang-parity` | about 700 lines plus the tool | 8, once there is nothing left to compare |

### Public surface

| Item | Change | When |
|---|---|---|
| `Error::Bindgen` and `BindgenError` | A frontend-neutral error variant is added in stage 5. The bindgen variant is deprecated at the flip and removed with bindgen | 5, 7, 8 |
| `runtime` and `static` features | Kept as empty features for one release after deletion, then removed | 8 |
| `Builder::extra_clang_args` | Kept. The arguments go to the extractor | No change |
| `BINDGEN_EXTRA_CLANG_ARGS` | Read under a new name. The old name is honoured for one release | 5, 8 |
| `LIBCLANG_PATH` | No longer read | 8 |
| Book and README | Install steps, bug reporting advice and the contributor workflow are rewritten for the extractor | 7 |

Removing public items is a breaking change. It lands in a release whose
notes say so, never in a patch release.

## Pitfalls

Each pitfall below has been seen in the proof of concept or follows directly
from the inventory above.

| Pitfall | Where it bites | What the proposal does about it |
|---|---|---|
| A storage size smaller than Clang's | Rust allocates the object and C++ writes past the end | Size and alignment assertions on both sides for every byte-array type, mandatory and not switchable |
| The parse result still carries a bindgen habit after stage 3 | The IR-1 reader has to imitate bindgen and the imitation is wrong in corners | Stage 3 ends with a check that no marker type and no flattened name is visible after the reader. The check is a test, not a review |
| The two frontends disagree and the engine was depending on the wrong answer | Special members: the engine's own derivation is wrong in 417 rows of the full comparison | The derivation moves into the bindgen reader in stage 3. Under the Clang frontend the fact is read. Each resulting output difference is listed with its C++ rule |
| A late need forces a second parse | The engine learns it needs an instantiation only during analysis | Stage 4 makes every need a request item up front. The harness reports round trips per unit so a regression is visible |
| One failed instantiation ends the unit | Seen in the comparison | Failures stay with their request. A Clang error that is fatal by default, such as template recursion depth, still ends the unit. See [limits-and-next.md](limits-and-next.md) |
| The extractor and the build disagree about the target | Layout facts for the wrong ABI, silently | The target is always passed explicitly and echoed in the response. The reader refuses a response for another target |
| Standard library or SDK headers differ from what the build's compiler uses | Layout of standard types differs between libc++ and libstdc++ and between versions | Same exposure as today with libclang. The response reports the resource directory and the include search paths so a mismatch can be diagnosed |
| Process start cost on Windows | 284 ms on the first start of a new copy and about 50 ms afterwards, measured | One process per unit. A persistent session for many units is left open as a later optimisation |
| A killed or hung extractor | A build that never ends | A deadline per request. On timeout the whole process group or job object is killed. See [client.md](client.md) |
| Platform coverage of the extractor is narrower than libclang's | Users on a host without a release archive | A documented source build against LLVM 22 for those hosts. The bindgen frontend stays selectable until stage 8, and stage 8 does not start while a supported host lacks an extractor |
| Two large changes in flight at once | Stage 2 touches code generation broadly | Stage 2 is split by kind of item and each part is its own change |

### What stays as hard as it is today

The engine's own analysis is not made simpler by the frontend alone: overload
naming, wrapper decisions, ownership and the cxx bridge are unchanged. What
disappears is the layer that recovers C++ facts from Rust text.

## Decisions needed

Six decisions order the work. Each has a recommendation.

| # | Decision | Options | Recommendation |
|---|---|---|---|
| 1 | The interface between frontends and engine | A fact trait. IR-1 everywhere. A per-fact mix. The parse result as the seam | The parse result as the seam, one frontend per unit |
| 2 | Where the IR-1 model types live | In the client crate, with the engine depending on it. In a separate model crate. A copy inside the engine | In the client crate. The reader is the only engine module that sees them, so a separate crate buys nothing yet |
| 3 | A POD type whose shape the record writer does not handle | Refuse the type. Fall back to byte-array storage with accessors | Fall back. It is always correct and the note says which member caused it |
| 4 | When the proof-of-concept code reaches main | Before stage 2, as an unwired crate with its CI job. Only at stage 5, together with the reader | Before stage 2. The crate is not wired into the engine, the CI job protects it from rot and stage 5 becomes a small diff |
| 5 | How users get the extractor | Explicit path only. An install command with a per-user cache. A download from the build script | The install command with a cache, plus the explicit path. Never a download from a build script |
| 6 | How long bindgen stays selectable after the flip | Deleted in the same release. Kept for one release. Kept until every supported host has an archive | One release, and not deleted while a supported host lacks an extractor |

### Already decided

- A standalone Clang tool is the direction, with no intermediate step on
  unpatched bindgen.
- Non-POD classes are stored as an aligned byte array sized by Clang.
- The engine writes `#[repr(C)]` records itself.
- LLVM 22 is the only supported version. `compat.h` is the one place for
  version differences.
- The proof of concept is polished before integration starts.
