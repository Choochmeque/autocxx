# Limits and next steps

This page lists what the proof of concept cannot do, what is broken and what
has not been verified. It then lists the open design questions with their
options and costs. Last comes the path from here to an engine that reads
IR-1, with what would prove each step. Each design item carries the state
that the design brief records for it: decided, proposed or open.

## Contents

- [Limits and defects](#limits-and-defects)
  - [Extractor](#extractor)
  - [Client](#client)
  - [Capture and comparer](#capture-and-comparer)
  - [Engine side found by the comparison](#engine-side-found-by-the-comparison)
- [Not verified](#not-verified)
- [Design state](#design-state)
- [Open design questions](#open-design-questions)
  - [One interface, two implementations](#one-interface-two-implementations)
  - [Where the model types live](#where-the-model-types-live)
  - [Distribution and installation](#distribution-and-installation)
  - [Non-POD storage as an aligned byte array](#non-pod-storage-as-an-aligned-byte-array)
  - [The record writer](#the-record-writer)
  - [Completeness by use](#completeness-by-use)
  - [LLVM version](#llvm-version)
  - [Partial results](#partial-results)
- [Path to the engine reading IR-1](#path-to-the-engine-reading-ir-1)

## Limits and defects

### Extractor

| Item | Kind | Details |
|---|---|---|
| A dependent `auto` return type crashes the extractor | Defect | `collapse()` uses the null deduced type. Reproduces on LLVM 21 and 22. See [results.md](results.md#extractor-crash-deduced-auto-in-a-function-template) |
| A selector containing `<` is treated as an instantiation | Defect | `std::operator<` becomes `using __autocxx_inst_0 = std::operator<;`. See [results.md](results.md#extractor-defect-a-fatal-error-during-extraction) |
| Completing an undefined specialization is a hard error | Defect | Errors from `RequireCompleteType` count toward Clang's error limit and end in a fatal error for the whole unit. Reproduces on LLVM 21 and 22, on macOS ARM64 and Linux ARM64. The brief (r9) asks that a failed completion stay local to its request |
| Unknown request keys are checked before the protocol number | Defect | A request from a newer protocol gets `bad_request` instead of `protocol_mismatch`. See [protocol.md](protocol.md) |
| An `extern` variable without an initializer reports `not_found` as a constant | Limit | The constant is read from the synthetic `#ifdef` lines. See [ir1.md](ir1.md) |
| Operators cannot be selected | Limit | Selector lookup takes identifiers only. 114 engine_only entities in the full run |
| Anonymous names contain absolute paths | Limit | They differ between hosts and checkouts. See [extractor.md](extractor.md) |
| Names of unnamed classes and lambdas change with the LLVM version | Limit | Clang 22 prints `(unnamed struct)` and `(lambda)` where Clang 21 printed `(anonymous struct)` and `(anonymous class)`. The graph needs its own spelling for them. See [results.md](results.md#what-llvm-22-changes) |
| `tool.resource_dir` separators on Windows | Limit | The build default is reported with `/`, the directory found beside the executable with `\` |
| No diagnostic ranges or include stack | Limit | A diagnostic has one location |
| No "matched but not extractable" status for a selector | Limit | A matched declaration the extractor cannot model becomes an `Unsupported` entity |
| `no_ast` and `unstable_state` | Unknown | The codes exist. No run in these checks produced them |

### Client

| Item | Kind | Details |
|---|---|---|
| A refusal with diagnostics attributed to decls becomes `InvalidGraph` | Defect | `refusal()` builds its tables with `Tables::files_only`. See [client.md](client.md) |
| The protocol mismatch message does not name the executable path | Limit | The brief (r9) asks for both versions and the path |
| The `special_members` and `implicit_members_declared` invariant is not checked | Limit | The client accepts a record that claims declared implicit members without slots |
| `serde_json` is a non-optional dependency of the engine | Limit | `engine/Cargo.toml` line 80. It is needed by the observer that writes the capture |

### Capture and comparer

| Item | Kind | Details |
|---|---|---|
| A header included by an absolute path outside the include directories is not captured | Limit | Unit `74639-1657` in [results.md](results.md#capture-gap-absolute-includes) |
| The `--target` bindgen adds on its own is not passed to the extractor | Limit | Facts that depend on the target can differ for that reason alone |
| `bool` enum values stripped to empty | Comparer gap | |
| `type_` unescaped to `type` | Comparer gap | |
| Named bases not alias-normalised | Comparer gap | |
| bindgen's union wrapper field not filtered | Comparer gap | |
| cv on array elements not normalised | Comparer gap | |
| `concrete!` and `subclass!` names not translated | Comparer gap | |
| Nested classes of specializations do not pair | Comparer gap | |
| Anonymous names do not pair | Comparer gap | Names of unnamed classes are not translated, on either LLVM version |
| `__va_list` against `std::__va_list` | Comparer gap | Linux ARM64: the engine drops the scope of `va_list`'s structure. 1 `function.params` and 4 `special.entity` rows |
| Standard typedef names not resolved | Comparer gap | |
| Template arguments of spelled types not qualified | Comparer gap | |
| Semantic deletion compared with the written `= default` | Comparer gap | |

Each gap has a real example in [results.md](results.md#gaps-in-the-comparer).

### Engine side found by the comparison

| Item | Details |
|---|---|
| Implicit move constructor reported absent when a member has only a copy constructor | 417 rows. `engine/src/conversion/analysis/fun/implicit_constructors.rs` |
| Special members unknown for a class whose base is a specialization | bindgen makes the base opaque |
| Enumerators with a duplicate value dropped | Rust enum variants cannot alias |
| `dt_TB::Kind::KA` reported as 0 | Cause unknown |
| `static false_type __test(...)` reported as not variadic | Linux ARM64, 2 rows. Clang is right. Cause not investigated |

## Not verified

The extractor builds and the crate's tests pass on macOS ARM64 with LLVM 21
and 22, on Linux ARM64 (Ubuntu 25.10) with LLVM 22 and on Windows 11 ARM64
with LLVM 22. The full comparison ran on macOS and Linux. See
[results.md](results.md#other-hosts-and-llvm-22). What remains:

| Item | State |
|---|---|
| x86_64 hosts | Not built. On Windows an x64 build of a smaller LibTooling tool ran under emulation |
| The full integration suite through the comparer on Windows | Only a sample of six name filters. See [results.md](results.md#other-hosts-and-llvm-22) |
| A Windows machine without Visual Studio | Not tried. Without it there are no MSVC standard library or SDK headers to parse |
| A Linux program that does not need the host's libstdc++ | Not built. It needs `-static-libstdc++` against an older sysroot |
| A Linux build without the zlib, zstd and libxml2 development packages | Not tried |
| Generated output identical with the observer on and off | Not shown. The integration tests have a fingerprint mode (`AUTOCXX_TEST_FINGERPRINTS`) that could show it |
| Output identical across LLVM versions | On macOS ARM64 LLVM 21 and 22 give the same counts in every fact group. Five rows differ in the spelling of unnamed classes |
| Output identical across hosts | Not expected: the standard library and the target change the facts. See [results.md](results.md#other-hosts-and-llvm-22) |
| A CI job that builds the extractor | None exists on any host |
| A clean machine that never had a toolchain | Not done |
| `std::vector<Arr<float, 4>>` behind a pointer, inline and in both orders | Not tested here. The brief keeps item 8 open until it passes |

## Design state

The brief records these states. "Code" says what the proof of concept does
today.

| Item | State in the brief | Code |
|---|---|---|
| No intermediate bindgen step. The engine writes `#[repr(C)]` records itself | Decided (r5) | Engine unchanged |
| Non-POD classes are an aligned byte array sized by Clang. The record writer serves POD only. Implicit-constructor analysis reads members from the extractor | Decided (r7) | Engine unchanged. IR-1 carries the member facts |
| The prototype lives in the workspace as its own crate | Decided (r7) | Done: `clang/` |
| A companion `autocxx-clang` crate owns the graph and manages the executable | Proposed | Done with a different API from the brief's sketch. See [client.md](client.md) |
| Completeness by the strongest use | Proposed (r8), agreed (r9), item 8 open | `required` is `layout` or `declaration` |
| Dependency modes | Proposed (r8) | Implemented. See [ir1.md](ir1.md) |
| Byte-array storage only for concrete instantiations | Proposed (r9) | Not started |
| Size and alignment assertions mandatory for every byte-array type | Proposed (r9) | Not started |
| On a `partial` status bind only declarations whose referenced types are all valid, transitively | Proposed (r9) | The client marks invalid nodes. Nothing reads them yet |
| The version-skew message names both versions and the path | Proposed (r9) | Names both versions only |
| `build.rs` never downloads. Order: path, then installed cache, then opt-in download | Proposed (r2) | Explicit path and `AUTOCXX_CLANG_PATH` only |
| Pin LLVM 22 for release binaries | Proposed (r6) | Built and run against LLVM 21 and 22 |
| Installation policy, exact schema, platform guarantees, persistent sessions | Open | |

Open items from the brief's list "Still open after this revision":

| # | Item | State |
|---|---|---|
| 1 | Linux build with LLVM 22 and a glibc floor of 2.34 | Built on Linux ARM64. Highest symbol versions `GLIBC_2.34` and `GLIBCXX_3.4.30`. A program free of the host's libstdc++ is not built |
| 2 | x86_64 Linux, Windows and Intel macOS | Open |
| 3 | Static against dynamic parse gap on macOS | Open |
| 4 | Root cause of the `cl` crash, or clang-cl only on Windows | Open |
| 5 | Machines that never had a toolchain | Open |
| 6 | Parity harness over the integration fixtures | Full runs on macOS ARM64 and Linux ARM64, a sample on Windows ARM64. See [results.md](results.md) |
| 7 | Bitfield and virtual-base offsets for foreign targets | Open |
| 8 | A standard-library specialization used by value in selected mode | Open |

## Open design questions

### One interface, two implementations

During migration the engine must read facts from either bindgen or the
extractor and compare them.

| Option | Mechanism | Cost |
|---|---|---|
| A. A fact interface in the engine | A trait with one implementation over bindgen's output and one over IR-1 | The engine's analysis passes must be rewritten to read through the trait. The parity observers become the trait's test |
| B. IR-1 as the interface | The bindgen path is converted into IR-1 and the engine reads only IR-1 | One reader in the engine. The conversion from bindgen must recover facts bindgen does not carry. `absent_by_design` lists them |
| C. Extractor beside bindgen, no shared interface | The engine reads IR-1 for some facts and bindgen for the rest | No rewrite up front. Two sources of truth per fact until the end |

The comparer already holds a small version of option A: both sides are
reduced to one record format. See [comparison.md](comparison.md).

### Where the model types live

| Option | Cost |
|---|---|
| In `autocxx-clang` (today: `clang/src/model.rs`). The engine depends on the client crate | The engine links process handling and `serde_json` it does not use at analysis time |
| A separate model crate used by both | One more crate to publish and version. The protocol stays private to the client |
| The engine keeps its own fact model and converts | A second set of types to keep in step |

### Distribution and installation

| Fact | Source |
|---|---|
| 8 to 10 MB per host with `xz`, builtin headers included | Brief, measured |
| crates.io default limit of 10 MB per crate | Brief, not measured |
| docs.rs builds run without network access | Brief, not measured |
| macOS signing and quarantine | Brief, not confirmed |
| Windows Defender: 284 ms on the first start of a new copy, about 50 ms later | Brief, measured |
| License notices for the package | Not assembled |
| musl hosts cannot run a glibc binary | Brief, open |

Options for installation: an explicit path only (today), an installed cache
filled by an explicit command, an opt-in download with a digest compiled
into the crate, a source build against a distro LLVM. The brief proposes the
first three in that order and support for a small range of LLVM versions in
the source for distro packagers.

### Non-POD storage as an aligned byte array

Decided (r7). The open part is generic parameters. A byte array needs one
size and one alignment. A class template has one per instantiation.

| Option | Cost |
|---|---|
| Concrete instantiations only (proposed in r9) | Every bound non-POD type must be concrete before Rust is written. The engine is already moving to concrete instantiations |
| A generic wrapper with another storage form | The marker type and its variance become a choice. Two storage forms to maintain |

Rust allocates these types (`within_box`, `within_cpp_pin`, stack
emplacement). A size smaller than Clang's is a write past the end. The
brief therefore proposes that every byte-array type gets the size and
alignment assertions the engine already writes in
`engine/src/conversion/layout_assertions.rs`.

### The record writer

Decided (r5): the engine writes `#[repr(C)]` records for POD types. The
brief's checklist names what it must handle and which extractor fact each
needs:

| Shape | Fact in IR-1 |
|---|---|
| Plain fields | Type and offset per field |
| Padding between fields and at the tail | Offsets, size, data size |
| Bitfield runs | Bit offset, width and signedness |
| Arrays and `std::array` | Element type and extent |
| Function-pointer fields | Signature and calling convention |
| Single base as leading field | Base offset and layout |
| Over-aligned record | Alignment |
| Packed record | The pack attribute |
| Empty record | Size and alignment |
| Enums | Underlying type and values |
| const and volatile members | Qualifiers per field |

Unions, virtual bases, vtable pointers, anonymous members,
`[[no_unique_address]]`, `long double` and flexible arrays are refused
today. The brief names test coverage missing before the writer is trusted:
a flexible array member, a union with a non-trivial member, `char8_t` and
`char32_t` fields in a POD. Which of these IR-1 already carries in full is
listed in [ir1.md](ir1.md).

### Completeness by use

The proof of concept completes a type when a use needs its layout. Unit
`74639-2618` shows the cost: completing undefined std specializations raised
errors that ended the whole unit. Options:

| Option | Cost |
|---|---|
| Complete only types whose definition is visible | Needs a check before `RequireCompleteType`. A type with no definition becomes an incomplete node |
| Keep errors from completion local to the request | Needs a per-request status for instantiations and a way to keep these errors out of Clang's error limit |

The brief (r9) asks for both effects.

### LLVM version

The brief's decision table records LLVM 21 for the prototype. The r6
recommendation is LLVM 22 for release binaries, because the MSVC STL
refuses Clang versions below its minimum. The code builds and runs against
LLVM 21 and 22. `clang/extractor/src/compat.h` covers the API differences.
Its LLVM 22 branches are linked and run on macOS ARM64, Linux ARM64 and
Windows ARM64. See [extractor.md](extractor.md#llvm-21-and-22).

### Partial results

A `partial` response marks invalid declarations and types. The brief (r9)
proposes that the engine binds only declarations whose referenced types are
all valid, with "referenced" taken transitively. Open: whether the
transitive check lives in the client or the engine.

## Path to the engine reading IR-1

Each step names what would prove it done.

| # | Step | Proof |
|---|---|---|
| 1 | Fix the three extractor defects and the client error path | A rerun of the full comparison has no `failed` unit except capture gaps. New acceptance tests for a dependent `auto`, an operator selector and an undefined specialization |
| 2 | Close the comparer gaps | The same rerun shows none of the examples in [results.md](results.md#gaps-in-the-comparer) |
| 3 | Pass bindgen's `--target` and capture absolute includes | Unit `74639-1657` compares |
| 4 | Build the extractor in CI on macOS ARM64, Linux ARM64 and Windows ARM64 | A job that builds it and runs the client's acceptance and end-to-end tests |
| 5 | Show the observer changes nothing | Fingerprints of every fixture are identical with `AUTOCXX_CLANG_PARITY` set and unset |
| 6 | Choose the interface and the home of the model types | A decision recorded in the brief |
| 7 | The engine reads special members and implicit-constructor facts from IR-1 | Every `special_members` difference is either gone or listed with the C++ rule that makes Clang right. The 417 move-constructor rows become `same` on the Clang value |
| 8 | Non-POD storage from IR-1 sizes | Size and alignment assertions on both sides for every byte-array type. Compile-fail tests for unintended `Unpin`, `Send` and `Sync`. Destruction runs once |
| 9 | The record writer for POD types | The checklist shapes with layout assertions on both sides. The missing tests named in the brief |
| 10 | Remove bindgen | The full suite passes on every CI host with the extractor alone |

Until step 10 the brief proposes keeping the bindgen frontend selectable,
so a host without an extractor binary still builds.
