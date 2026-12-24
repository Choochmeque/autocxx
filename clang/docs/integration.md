# Integration of autocxx-clang and retirement of bindgen

Revision 2, a proposal. Nothing in it is decided except the items under
[Already decided](#already-decided).

## Changes since revision 1

Corrected:

- Counts: 57 `denote_*` callbacks implemented, 16 marker kinds written by
  patches plus one the engine makes, 5,801 lines in the sanitizer and the tidy
  pass. The figure of 44,000 engine lines is replaced by counts of the files
  that go.
- The table [What IR-1 already carries](#what-ir-1-already-carries): every
  "None" was checked again. Default-argument text is no longer an addition:
  the engine reads only the count of trailing defaulted parameters, which
  `Param.has_default` gives.
- System headers and the SDK: the engine asks an installed clang for them
  today and the extractor adds none.
- The target triple: today the engine passes one only for Windows.
- Hosts: the extractor is built on three hosts, not on every CI host.
- Distribution: no install command, cache or archive exists. The archive
  size given in revision 1 was not measured again.
- `CLANG_PATH` stays in use. The docs.rs statement and the archive size are
  marked as not verified.
- Version agreement: the client checks only the protocol number today.
- Round trips: one statement in all places.
- Stage 2: bindgen does not report data size or base offsets, so field-by-field
  POD records cannot be written on main from bindgen's facts alone.

Added:

- A complete table of [model and protocol additions](#model-and-protocol-additions).
- Per stage: what it needs, its proof and whether it changes behaviour or
  public API. Stage 1 lists its defects and its CI job.
- [Proof of equivalence](#proof-of-equivalence), [Errors and
  diagnostics](#errors-and-diagnostics) and [Coexistence and
  rollback](#coexistence-and-rollback).
- Environment, reruns and CI under [Build integration and
  distribution](#build-integration-and-distribution).
- The stage 8 housekeeping list.
- Decided: standard types are found by canonical name, `rustbindgen`
  annotations in user headers stop the build with a message, the error
  policy is strict.
- [Set aside for now](#set-aside-for-now): the target triple policy,
  publishing and distribution, builds for x86_64 hosts.
- Decisions 6 to 17.
- One-line definitions of terms at first use.

## Contents

- [Changes since revision 1](#changes-since-revision-1)
- [Summary](#summary)
- [Where the engine depends on bindgen today](#where-the-engine-depends-on-bindgen-today)
- [Target architecture](#target-architecture)
- [The interface](#the-interface)
- [Migration stages](#migration-stages)
- [Proof of equivalence](#proof-of-equivalence)
- [Storage and records](#storage-and-records)
- [Templates, instantiations and completeness](#templates-instantiations-and-completeness)
- [Build integration and distribution](#build-integration-and-distribution)
- [Errors and diagnostics](#errors-and-diagnostics)
- [Coexistence and rollback](#coexistence-and-rollback)
- [What gets deleted](#what-gets-deleted)
- [Pitfalls](#pitfalls)
- [Set aside for now](#set-aside-for-now)
- [Decisions needed](#decisions-needed)

## Summary

The engine gets a second frontend. A frontend is the part that parses C++
and fills the parse result, the list of APIs that analysis starts from. The
new one reads IR-1, the declaration graph that the autocxx-clang extractor
answers with (see [ir1.md](ir1.md)). It produces the same parse result that
the bindgen frontend produces today. Everything after parsing stays one code
path. Bindgen remains the default until the Clang frontend passes the whole
integration suite on every CI host. Then the default flips. Then bindgen, its
fork and its patches are deleted.

The proposal rests on four rules.

- **One seam.** The two frontends meet at the parse result. There is no trait
  over individual facts and no conversion of bindgen output into IR-1.
- **One frontend per translation unit.** A unit, the C++ of one
  `include_cpp!` block, is parsed by bindgen or by the extractor, never by
  both. No fact store ever has two sources of truth in a build that generates
  code.
- **The seam is made neutral on main first.** Every place where the parse
  result carries bindgen's own output is replaced by a structured fact before
  the Clang frontend needs it. This keeps the branch small and each step
  reviewable.
- **Proof is mechanical.** Each stage is proven by the integration suite and
  by a comparison of generated output. The tool for comparing output across
  the two frontends does not exist yet. See [Proof of
  equivalence](#proof-of-equivalence).

Seventeen decisions are open. They are listed in [Decisions
needed](#decisions-needed). Three topics are [set aside for
now](#set-aside-for-now).

## Where the engine depends on bindgen today

The engine depends on bindgen through four channels. One of them reaches
all the way into the generated code. The numbers below are counted on this
branch.

### Bindgen as a dependency

- Bindgen 0.73.2 is a git submodule. `engine/build.rs` applies 141 patch files
  to it, about 20,000 changed lines. The result is mounted as a module of
  the engine.
- The engine depends on `clang-sys` directly to find the C++ standard library
  search paths. It asks an installed clang executable, found next to the
  loaded libclang or on the usual paths. The answer is passed as `-isystem`
  arguments.
- The engine also runs a clang executable of its own: `get_clang_path` takes
  `CLANG_PATH`, then `CXX`, then `clang++`. It is used to preprocess headers
  for repro cases and by `tools/reduce`.
- No other workspace crate depends on bindgen or libclang. The build and
  command-line crates only forward the `runtime` and `static` features.

### The four channels

| Channel | What flows through it | Where it is read | Size |
|---|---|---|---|
| 1. Rust items | Bindgen's output as text, parsed again with `syn`: structs, newtype enums, aliases, functions in extern blocks, constants, statics, the `root::` module tree | `parse/parse_bindgen.rs`, `parse/parse_foreign_mod.rs` | about 2,400 lines |
| 2. Marker types | C++ facts encoded as fake Rust types inside those items, such as `__bindgen_marker_CppName`, `Const`, `Reference`, `Specialization`, `FunctionSignature`, `Opaque`. 16 kinds written by patches and one, `HiddenClassArgument`, made by the engine | `parse/specializations.rs`, `parse/function_signatures.rs`, `parse/anonymous_namespaces.rs`, `clang_type_text.rs` | about 8,600 lines |
| 3. Callbacks | 57 patched `denote_*` callbacks implemented by the engine plus seven of bindgen's own callbacks, beside the item stream: C++ names, namespaces, bases, access, layout, field offsets, special members, virtual and final, exception specifications, operators, default-argument counts, using-declarations, attributes, linkage | `parse_callbacks.rs` | about 4,600 lines |
| 4. Generated code | The whole module that bindgen wrote is kept, rewritten in place and emitted as `mod bindgen` in the user's output: `#[repr(C)]` structs, bitfield units, union wrappers, enums, extern declarations, constants | `codegen_rs/bindgen_sanitizer.rs`, `codegen_rs/tidy.rs` | 5,801 lines |

Channels 1 to 3 are input. A second frontend can replace them by producing
the same parse result. Channel 4 is different: bindgen's text is part of the
product. It is the reason the parse result is not neutral today. Removing it
is the first part of the migration.

### Text that is pasted into the header for bindgen

The engine adds its own C++ to what bindgen parses. There are two kinds.

- **Probes and typedefs.** A probe for the C++ standard, layout probes,
  probes for `iterable!` and typedefs for `concrete!`. The answers come back
  through channels 1 to 3 under names the engine invented. Each of these
  becomes a request item to the extractor: one selector, instantiation,
  layout or constant in the request.
- **Stand-ins.** The prelude of known types writes small classes marked
  `<div rustbindgen="true" replaces="std::string">` for `std::string`,
  `std::vector`, `std::unique_ptr`, `rust::Str` and other types cxx owns.
  Bindgen then puts the stand-in in place of the real type everywhere. This is
  a substitution, not a probe. Clang has no such feature. User headers can
  carry the same annotations and tests use them. Under the Clang frontend the
  prelude goes away. See [Selection and
  substitution](#selection-and-substitution).

### What IR-1 already carries

| Fact group | In IR-1 | Gap |
|---|---|---|
| Records, fields, bases, layout | Yes | No pack value or `alignas` as written. No alignment for non-record types. No default member initializer. Bitfield storage units are not modelled: the record writer derives accessors from bit offsets and widths |
| Functions, methods, parameters, overload sets | Partly | A function declaration has no calling convention, linkage or symbol name. An overload set holds only functions in the graph. `Param.has_default` gives the count of trailing defaulted parameters, which is all the engine reads |
| Special members and implicit constructors | Yes | None in the model. The engine's own answer differs in 1,234 rows. 417 have a known cause where Clang is right. Not all others are explained |
| Virtual, pure, override, final, abstract | Partly | `final` on a member function is not carried. Whether `Decl.attributes` holds it is not verified |
| Enums, aliases, namespaces, nested types, access | Partly | Alias templates are unsupported rows. A selected enumerator has no value. Enumerators carry no attributes or docs. A namespace lists no members |
| Templates and instantiations | Yes | Member function templates are listed by name only. Function templates carry no parameter list. Variable templates are not marked |
| Constants and macros | Partly | Floating values may lose precision. String macros come as an expression. `extern const` without initializer is `not_found`. Macros of system headers are left out. Evaluating a macro needs a second request |
| Function pointers and calling conventions | Partly | Function types carry a calling convention. Function declarations do not |
| Exception specifications | Yes | None. More precise than bindgen |
| Using-declarations and inherited members | Partly | A namespace-scope using-declaration is visible only through the selector that matched it. `using enum` is not handled |
| Attributes | Partly | Spellings of declaration attributes only. No arguments, scope or message. Nothing on parameters, the object, enumerators or fields. Type attributes such as `lifetimebound` collapse |
| Operators and conversions | Partly | Member operators and conversions yes. Operators cannot be selected. Non-member and hidden-friend operators are not found |
| Linkage, storage class, `thread_local`, visibility | No | To add, with symbol names and language linkage. The engine reads them today through callbacks and bindgen's `#[link_name]` |
| Comments | Partly | Documentation comments on named declarations. None on fields, enumerators and parameters |

The full list of additions is in [Model and protocol
additions](#model-and-protocol-additions). See [ir1.md](ir1.md) for the
model as it stands.

### Public surface that names bindgen or libclang

- **API:** `Error::Bindgen` and the re-exported `BindgenError`,
  `Builder::extra_clang_args`, `make_clang_args`, `get_clang_path`,
  `preprocess`. `tools/reduce` uses the last three. The probe errors
  `IterableProbe`, `ConcreteProbe` and `ImportProbe` carry clang's diagnostic
  text. `Error` and `BuilderError` are not `#[non_exhaustive]`.
- **Cargo features:** `runtime` and `static`, which select how libclang is
  linked.
- **Environment:** `BINDGEN_EXTRA_CLANG_ARGS` with its per-target variants,
  `LIBCLANG_PATH`, `LLVM_CONFIG_PATH`, `CLANG_PATH` and `CXX`.
- **Language the user sees:** refusal notes that name bindgen, a book anchor
  `#types-bindgen-cannot-name` linked from refusal notes, directive names
  written in bindgen's flattened form `Outer_Inner`, generated names with
  `_bindgen_original` and `_bindgen_mod_id_`, `mod bindgen` in the output,
  `rustbindgen` annotations in user headers and `opaque!` documented as an
  instruction to bindgen.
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

The parity comparer, `tools/clang-parity`, reads facts that the observer
`parity_facts.rs` recorded during a bindgen run and compares them with IR-1.
It never feeds a writer.

The extractor is a separate executable built on Clang 22. The client crate
starts it once per unit, sends one JSON request and reads one JSON response,
the IR-1 graph. The IR-1 reader validates the graph and builds the same list
of APIs that the bindgen reader builds. Analysis and both writers are shared.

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
every analysis pass starts from it and none of them calls bindgen. In the code
it is the `Api` list that `engine/src/conversion/mod.rs` hands to analysis.

| Option | Mechanism | What it costs | Verdict |
|---|---|---|---|
| A. Fact trait | A trait with one implementation over bindgen output and one over IR-1. Analysis passes ask the trait | Every pass is rewritten to ask through the trait. The trait has to be designed for both sources before either is understood well | No |
| B. IR-1 everywhere | Bindgen output is converted into IR-1. The engine reads only IR-1 | The converter must recover facts bindgen does not carry. All of that work is thrown away when bindgen goes | No |
| C. Per-fact mix | The engine reads some facts from IR-1 and the rest from bindgen in the same unit | Two sources of truth per unit. Every join between them needs a name translation that can be wrong | No |
| D. Parse result as the seam | A second reader turns IR-1 into the parse result. One switch picks the reader for the whole unit | The parse result must stop carrying bindgen's own output first. That work is useful by itself | Recommended |

Option D only works if the parse result is neutral. Today it is not: it
carries Rust items that bindgen wrote, Rust types that bindgen chose and
names in bindgen's flattened form. The first migration stages remove them one
at a time on main, with bindgen still the only frontend. Each removal is
checked by comparing generated output before and after.

The switch is a setting on the builder with an environment override for
tests. It is not a cargo feature that selects the frontend, because features
are unified across a dependency graph and two crates in one build could then
disagree. Whether the setting applies per builder, per unit or per process
and what `autocxx-gen` takes for it is decision 11. Whether a separate
default-on feature compiles bindgen in or out is part of the same decision.

## Migration stages

The migration is eight stages in a fixed order. Stages 2 to 4 happen on main
with bindgen as the only frontend and change no input source. Stage 5 adds
the second frontend. Stages 6 to 8 retire the first.

| # | Stage | What it replaces | Users see a change | Public API change |
|---|---|---|---|---|
| 1 | Extractor ready | Nothing in the engine | No | No |
| 2 | The engine writes the generated Rust it has facts for | Most of channel 4 | Yes: generated definitions change | No |
| 3 | The parse result becomes neutral | Marker decoding in analysis, side tables keyed by bindgen names | No | No |
| 4 | Requests replace pasted probes | Probe and typedef text built in several places | No | No |
| 5 | The Clang frontend | Nothing yet. Bindgen stays the default | Only when selected | Yes, breaking: new builder setting and error variant |
| 6 | Distribution | The requirement that users install libclang | Set aside for now | Set aside for now |
| 7 | The default flips | The default only | Yes: output differs in listed classes | Deprecations |
| 8 | Bindgen is deleted | Channels 1 to 3 and the dependency | Yes: bindgen frontend gone | Yes, breaking: items and features removed |

A variant added to `Error` or `BuilderError` is a breaking change because
neither is `#[non_exhaustive]`. The repository's `public-api` CI job flags
it. Stage 5 therefore lands in a release whose notes say so, not only stage 8.

### Stage 1: extractor ready

The extractor and the client crate are made fit to be wired in. The engine
does not change.

Defects to remove first:

- A dependent `auto` return type crashes the extractor.
- A selector containing `<` is treated as an instantiation.
- Completing an undefined specialization counts toward Clang's error limit
  and ends the whole unit.
- Unknown request keys are checked before the protocol number, so a newer
  request gets `bad_request` instead of `protocol_mismatch`.
- A refusal with diagnostics attributed to declarations becomes
  `InvalidGraph` in the client.
- The protocol mismatch message does not name the executable's path.
- The client does not check the `special_members` invariant.
- The capture does not pass the `--target` bindgen adds on its own and does
  not capture headers included by an absolute path.
- Twelve comparer gaps listed in
  [limits-and-next.md](limits-and-next.md#capture-and-comparer).

Proof, in two separate parts:

- **A CI job**, new, that builds the extractor on macOS ARM64, Linux ARM64
  and Windows ARM64 and runs the client's acceptance and end-to-end tests
  with `AUTOCXX_CLANG_PATH` set. No such job exists yet. It needs a `ci:`
  label, an entry in the required gate and updates to the planner's
  self-tests.
- **A rerun of the full comparison** on macOS ARM64 and Linux ARM64 with no
  `failed` unit except capture gaps, units whose recorded inputs were
  incomplete. The full comparison is a manual capture of the whole suite
  plus a comparer run. It is not a CI job.

The comparison takes its selection from what bindgen read. It shows that the
extractor answers for those names. It does not show that the engine can state
its own selection. See [What the comparison
checks](#what-the-comparison-checks).

### Stage 2: the engine writes the generated Rust it has facts for

The engine stops copying bindgen's text into the output for every definition
whose facts it already holds. It holds them because the bindgen reader
already parsed them into the parse result.

What can land on main:

- Enums, constants, extern function declarations and extern statics, written
  by the engine. Symbol names still come from bindgen's `#[link_name]`.
- Non-POD classes as aligned byte arrays. Size and alignment come from the
  layout callback.

What bindgen reports for a POD record today: size and alignment, the bit
offset of each field (patch 117), bitfield accessor facts, the pack value as
written in bindgen's `#[repr(packed(N))]` and field types in bindgen's Rust
text. It does not report data size or base offsets. A record with a base
needs both. The field-by-field POD record writer therefore has three
options, decision 14:

- It waits for IR-1 and lands with stage 5.
- A new bindgen patch reports data size and base offsets, so the writer lands
  on main.
- A writer on main handles records without bases and leaves the rest to
  bindgen's text until stage 5.

Proof: size and alignment assertions on both sides for every byte-array type.
Layout assertions for every POD record the engine writes. Generated output
compared per unit before and after, with each class of change listed.
Stage 2 changes the generated files of nearly every fixture that binds a
type, so the local fingerprint mode cannot serve as this check. See [Proof of
equivalence](#proof-of-equivalence).

Users and API: generated definitions change in text. Auto traits of non-POD
types change where the byte-array marker removes `Unpin`, `Send` or `Sync`.
A type that falls back from POD loses public fields (decision 3). No public
API of the engine changes.

### Stage 3: the parse result becomes neutral

Types are stored as structure, not as Rust types with markers. Names are
stored as C++ identity, not as bindgen's flattened names. Facts from
callbacks move into the API they describe. Analyses that only compensate for
what bindgen cannot tell move into the bindgen reader, such as the
derivation of special members.

The Rust names users see keep their spelling. The engine's name index takes
over the allocator that bindgen runs today: nested flattening such as
`Outer_Inner`, numbering of colliding names and overload suffixes. Under
bindgen it reads source order from the reader. Whether the allocator can
reproduce bindgen's numbering for every fixture is not verified. The
fixtures with name clashes would verify it.

The opacity policy moves onto neutral facts: `opaque!`, standard library
internals and types bindgen cannot lay out. Today the engine's rules read the
`Opaque` marker.

Proof: no existing test changes. Generated output is identical per unit in
normal and forced-wrapper mode. A test checks that no marker type and no
flattened name is visible after the reader.

Users and API: none.

### Stage 4: requests replace pasted probes

The engine states what it needs as a list of selectors, instantiations,
layouts and constants. The bindgen reader lowers that list to pasted C++ as
today. Stand-ins stay pasted for bindgen. The Clang frontend pastes none: its
reader finds known types by canonical name. See [Selection and
substitution](#selection-and-substitution).

Proof: generated output is identical per unit in both modes.

Users and API: none. The probe errors keep their variants and texts on the
bindgen path.

### Stage 5: the Clang frontend

An IR-1 reader fills the parse result. A builder setting selects it. A
checked-in list names the tests that pass under it. A CI job runs that list
on the three hosts that build the extractor. The list may only grow.

Needs: the additions marked for stage 5 in [Model and protocol
additions](#model-and-protocol-additions). A selection the engine states
itself (decision 7). System header discovery (decision 8). The error policy
in [Errors and diagnostics](#errors-and-diagnostics). The target triple
policy, which is set aside for now.

Proof: the list equals the whole suite on those hosts in both modes.
Generated output across the two frontends differs only in classes that are
listed with the C++ rule that makes Clang right. What "list", "class" and
"mode" mean is decision 6.

Users and API: none for users who do not select it. A builder setting, its
environment variable and a frontend-neutral error variant are added. The
variant is a breaking change (decision 12). The engine starts to depend on
`autocxx-clang`, which is `publish = false` today.

### Stage 6: distribution

Set aside for now. See [Set aside for now](#set-aside-for-now). Today a user
of the Clang frontend gives the executable's path. A supported host is a host
the project promises an extractor for. That set is not defined yet.

### Stage 7: the default flips

The Clang frontend is the default. Bindgen stays selectable for one release
(decision 5). The test list runs on every CI host, which needs extractors for
Linux x86_64 and Windows x86_64 first. Those builds are set aside for now.

Proof: a release ships with the new default. Every report filed against it
is answered or listed.

Users and API: generated output differs in the listed classes. Types that
bindgen made opaque become real types. Downstream code can stop compiling,
so this is a breaking release. The bindgen error variant and the old environment names are deprecated.

### Stage 8: bindgen is deleted

See [What gets deleted](#what-gets-deleted).

Proof: the suite passes on every CI host with no bindgen in the tree.

Users and API: breaking. Public items and features are removed.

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
| Name index | The remaining naming sites moved in, the Rust name allocator included |
| Instantiation index | Keys by identity instead of spelling |
| Class graph | Parse-time walks moved onto it and one answer type for every query |

### Model and protocol additions

Each model or request change raises the protocol number and is made before
the reader that needs it. Kinds: **model field** is a new field or row in
IR-1. **Request form** is a new way to ask. **Extractor behaviour** changes
what the extractor does without a new field. **Engine work** needs no
extractor change.

| What is missing | What in the engine needs it | Kind | Stage |
|---|---|---|---|
| Linkage and storage class of functions and variables | Which symbol exists, shims for internal-linkage functions | Model field | 5 |
| `thread_local` of variables and static members. `inline` and initializer of static members | Per-thread accessors, static member access | Model field | 5 |
| Visibility attribute value and whether the unit defines the entity | Hidden-visibility functions and variables | Model field | 5 |
| Calling convention of a function declaration, member functions included | The ABI of every extern declaration, refusal of conventions Rust lacks | Model field | 5 |
| Attributes in full: arguments, scope, target, availability message, unknown ones as written | The attribute policy: refusals, `#[deprecated]`, `#[must_use]`, never-returning functions | Model field | 5 |
| Attributes on parameters, the object, enumerators and fields. Type attributes such as `lifetimebound` | Borrow handling, `[[no_unique_address]]` layout, enumerator deprecation | Model field | 5 |
| Symbol name of variables and `asm` labels | Extern statics the engine writes | Model field | 5 |
| Pack value and `alignas` as written. Alignment of non-record types | POD refusal of misplaced members, layout checks, the record writer | Model field | 5 |
| Default member initializer of a field | Implicit-constructor and POD analysis | Model field | 5 |
| Documentation comments on fields, enumerators and parameters | Docs on generated items. Which of these the engine copies today is not verified | Model field | 5 |
| Every declaration of a namespace-scope name: functions outside the graph, function templates, using-declarations | Whether `&ns::f` names one function, default-argument forms | Model field | 5 |
| Names a scope declares, classes hidden by a same-scope name, every declared namespace | Name hiding, anonymous-namespace collisions, namespace modules | Model field | 5 |
| Alias templates with parameters and target | Alias-template analysis | Model field | 5 |
| Parameters of function templates. Variable templates at namespace scope | Notes on templates the engine does not bind | Model field | 5 |
| Access, kind and parameter count of member function templates | Overload and signature checks | Model field | 5 |
| Value and enum of a selected enumerator. Whether `generate!` of an enumerator needs it is not verified | Enumerators of anonymous enums | Model field | 5 |
| C++23 explicit object parameter, `final` on a member function, deletion as written | Receiver handling, final checks, `= delete` as written | Model field | 5 |
| Namespace-scope using-declarations and directives as rows. `using enum` at both scopes | The using index, enumerators brought in by usings | Model field | 5 |
| Signedness of `wchar_t` | Bitfield accessors of `wchar_t` | Model field | 5 |
| Names of unnamed classes independent of paths and LLVM version | Generated names, deterministic output | Model field | 5 |
| Partial specializations of `std::hash`, `std::less`, `std::equal_to` told apart. The need is not verified | Map key support | Model field | 5 |
| Macros of system headers. The need is not verified | Macro replacement, `enable_if` conditions | Model field | 5 |
| Language linkage `extern "C"` | Nothing reads it today | Model field | None yet |
| Select everything outside system headers (`generate_all!`) or in a namespace (`generate_ns!`) | Those directives. `block!` has no form either | Request form | 5 |
| Select operators. Find non-member and hidden-friend operators of selected classes. A friend fact | All operator bindings, map key comparators | Request form and model field | 5 |
| Constants: full-precision floating values, string macros as strings, a "has initializer" bit, values of static members and `extern const`. Macro values without a second request | Constants from macros and variables | Request form and model field | 5 |
| System include and SDK discovery without an installed clang | Every unit that includes the standard library | Extractor behaviour | 5, 6 |
| Declaration order from source order. Ids follow first need today | API order, overload numbering | Engine work | 3, 5 |
| Known types not expanded unless asked. A stable canonical name for their specializations | Known-type lookup by name | Extractor behaviour | 5 |
| Known-type lookup by canonical name through inline namespaces. Detection of `rustbindgen` annotations in doc comments | Known types such as `std::string`, a stop with a message naming `opaque!` or `block!` | Engine work | 5 |
| Opacity policy restated on IR-1 facts | `opaque!`, standard library internals, POD refusals | Engine work | 3, 5 |
| Rust names from the engine's own allocator | Every user-visible name | Engine work | 3 |
| Rendering of raw comment text into `#[doc]` | Docs on bindings | Engine work | 5 |
| Errors and messages built from the client's errors and diagnostics | `Error`, refusal notes, compile-fail tests | Engine work | 5 |

Precision of floating constants is inferred from a sample value in
[ir1.md](ir1.md), `1.500000e+00`. It is not verified. A constant with more
than six significant digits would verify it.

## Proof of equivalence

### What exists today

The integration tests have a fingerprint mode, `AUTOCXX_TEST_FINGERPRINTS`.
It is a local pass cache. It hashes every file in a fixture's directory, the
generated files included, with the compiler command and the build
environment. A fixture whose digest matches a recorded pass is skipped. The
run reports `skipped`, `passed` or `failed` per fixture.

- It keeps digests only. It cannot show what differs or which class a
  difference belongs to. It cannot show "differs only in listed classes".
- It is refused when `CI` is set.
- A fixture that fails generation never reaches its report.
- The engine and bindgen are not in the digest, so a digest from one commit
  matches the same output from another. Locally this can show that a
  refactor left generated files identical: every fixture is `skipped`.
- Names of anonymous types contain absolute paths under the Clang frontend.
  A fixture whose output depends on its path is not covered.

### What the comparison checks

The parity comparer compares kind, signature, method qualifiers, access,
special members, exception kind, bases, field names and types, record size,
alignment, class key, abstract and final classes, enum facts and inherited
members.

These facts are not compared, although the engine reads them:

- calling convention, defaulted parameter count, `consteval`, `explicit`,
  `final` on member functions, parameter names
- linkage, `thread_local`, visibility, attributes
- namespace-scope usings, namespaces, constants, variables, macros
- field offsets, data size and bitfield widths, which the observer does not
  record although the engine receives field offsets
- the resolved `noexcept` answer and the assignment slots, which the engine
  does not record

The comparer also skips engine entities of the kinds `forward`, `opaque`,
`concrete`, `constant` and `variable`. A clean comparison therefore says
nothing about these facts. It compares facts, not generated code. It
compiles and runs nothing.

### What the proof needs

| Part | Proposal | Open |
|---|---|---|
| What is compared | The generated Rust and C++ of each unit, normalised for paths, plus the test result | Normalisation of anonymous names |
| Seam | The output of the two writers, so that one tool serves stages 2 to 8 | None |
| Corpus | The integration suite, the examples and the book snippets | Whether the examples and the book join the gate |
| Modes | Normal and forced-wrapper generation | Rust channels and hosts beyond the three |
| Allowed differences | Each class named with the C++ rule that makes it right and one example | Where the list lives and who may extend it |
| The test list for stage 5 | Unit of the list, enforcement of "only grows" | Decision 6 |
| CI use | A tool that writes a per-unit diff in CI | Whether it extends the fingerprint mode or replaces it |

A test passes under a frontend if its assertion holds. A weak assertion lets
a test pass while the output differs. The output comparison is what catches
that.

The observer must also be shown to change nothing: generated output
identical with `AUTOCXX_CLANG_PARITY` set and unset. Not shown yet.

## Storage and records

The engine stops emitting the module that bindgen wrote and writes every
generated definition itself. Type definitions are the hard part of that and
they are written from layout facts. On main, before the Clang frontend
exists, only the byte-array form and declarations whose facts the engine
holds can be written from bindgen's facts. The field-by-field POD record
writer needs data size and base offsets (decision 14).

Two storage forms cover every bound type.

| Kind of type | Rust form | Facts needed | What it replaces |
|---|---|---|---|
| Non-POD class | An aligned byte array of the size Clang reports, private, with a marker that removes `Unpin`, `Send` and `Sync` | Size and alignment | Bindgen's opaque or field-by-field struct for the same class |
| POD record | A `#[repr(C)]` struct the engine writes field by field | Offset, type and qualifiers per field, bitfield runs, base offset, size, data size, alignment, pack | Bindgen's struct text copied into the output |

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
  accessors that shift and mask. The writer produces the accessor facts that
  bindgen's storage units give today.
- A known type such as `std::string` is never written field by field. The
  reader stops at it.
- A record with a shape the writer does not handle is not refused as a
  whole. It falls back to the byte-array form with accessors, which is
  always correct (decision 3).
- Shapes that fall back at first: unions, virtual bases, vtable pointers,
  anonymous members, `[[no_unique_address]]`, `long double` fields and
  flexible arrays. These shapes are refused today. For them the fallback is
  a new capability, not a loss.

### What changes for users

A type requested with `generate_pod!` that falls back keeps its by-value
moves and its accessors but loses public Rust fields. The refusal note says
which member caused it. The promise that types plain today stay plain is not
verified. A run of the suite that lists every `generate_pod!` type that
falls back would verify it.

### Proof

Layout assertions on both sides for every type in the suite. Compile-fail
tests for unintended `Unpin`, `Send` and `Sync`. A test that destruction runs
exactly once for each storage form. Tests not written yet: a flexible array
member, a union with a non-trivial member, `char8_t` and `char32_t` fields in
a POD. Generated output compared per unit, each changed definition listed in
the change that makes it.

## Templates, instantiations and completeness

The extractor instantiates exactly what the engine asks for and reports each
request's outcome. This replaces the engine's present technique of pasting
typedefs and probe code into the header text so that bindgen sees an
instantiation.

### The request

A request to the extractor carries three lists: selectors, instantiations and
constants. A selector is a name the extractor looks up with Clang's qualified
lookup. The closure is what the extractor adds beyond the selected
declarations because they need it. See [protocol.md](protocol.md).

| Engine need today | How bindgen is made to serve it | With the extractor |
|---|---|---|
| `generate!` of a name | An allowlist pattern | A selector. Its status says matched, unmatched or ambiguous |
| `generate_all!` and `generate_ns!` | No allowlist, or a pattern `ns::.*` | No request form yet |
| Operators of a class | Bindgen walks every declaration | No request form yet. Operators cannot be selected |
| `block!` and `opaque!` | Blocklist and opaque patterns | No request form. Engine policy on the answer |
| `concrete!` of a specialization | A typedef pasted into the header, then found again by name | An instantiation request with the spelling the user wrote. The answer carries the type or the reason it failed |
| Members of an instantiated base | Marker patches that annotate what bindgen saw | The specialization's own record in the graph, with its bases and members |
| Layout of a type used by value | Bindgen's layout for whatever it happened to complete | The engine marks each use as needing layout or declaration only. The extractor completes a type only when a use needs layout |
| A constant's value | Parsed from bindgen's Rust constant | A constant request, evaluated by Clang |

### Selection and substitution

Bindgen walks every declaration of the header and the engine filters. The
extractor reports only what is selected and its closure. Three engine needs
have no request form today: everything outside system headers, everything in
a namespace and the operators of the selected classes. Decision 7 chooses
how the engine states them.

Directive names are written in several spellings: flattened such as
`Outer_Inner`, qualified with `::` and names the engine invents for
`concrete!` and `subclass!`. A selector takes a C++ qualified name. The
engine maps directive spellings to selectors before it sends them.

Standard types are found by name. Nothing is substituted in C++ and the
pasted prelude goes away under the Clang frontend.

- The IR-1 reader takes the canonical name of a type's declaration, looked
  through inline namespaces. It looks that name up in the known-types table
  of `known_types.rs`: `std::string`, `std::string_view`, `std::unique_ptr`,
  `std::shared_ptr`, `std::vector`, `rust::String`, `rust::Str` and the
  container that is safe to hold by value.
- A match is a known type. The reader goes no further into it.
- The extractor does not expand such a type unless asked. It gives each of
  their specializations a stable canonical name.
- Size and alignment of the real type come from Clang. The engine no longer
  sees a stand-in's size.
- A `rustbindgen` annotation in a doc comment of a user header is not carried
  over. The reader detects it and stops with a message that names the
  directive to use: `opaque!` for `opaque`, `block!` for `hide`. It is never
  ignored silently.

How much of the extractor's part holds today is not verified. Unselected
system classes already come as references with name, layout and traits.

### Rules

- A type with no visible definition is an incomplete node. It is never an
  error.
- A completion that really fails, such as a `static_assert` inside the
  instantiation, is reported for that request only. What follows depends on
  who asked. A directive's request fails the unit with the directive named.
  The engine's own request refuses that item only. See [Errors and
  diagnostics](#errors-and-diagnostics).
- A declaration left invalid by a failed completion is marked. Everything
  that refers to it is refused, followed transitively.
- One round trip per unit is the goal. Stage 4 turns every need known before
  parsing into a request item. Needs known only after the first answer take
  a second request for that unit: the concrete element type of a container,
  a macro to evaluate, the value of a static member or an enumerator. Each
  extra request repeats the whole parse. The test harness counts round trips
  per unit.

### What this removes

The marker patches for specialization arguments, the pasted typedef text, the
re-parse of C++ definitions inside the engine and the checks that compare a
printed Clang type against its structure. The engine's structured type model
stays. Its builder changes from parsing text that Clang printed to reading
the type rows of the graph.

## Build integration and distribution

Publishing, distribution, the target triple policy and builds for x86_64
hosts are set aside for now. See [Set aside for now](#set-aside-for-now).
This section states today's state and what the Clang frontend needs
regardless.

### How the engine finds the extractor

Today the client takes an explicit path or the `AUTOCXX_CLANG_PATH`
environment variable. Nothing else is looked up. `autocxx-gen` has no flag
for the extractor or for the frontend.

### Version agreement

The client checks only the protocol number. It reads `tool.version` and
`tool.llvm_version` from the response and compares neither. An extractor of
another crate version with the same protocol number goes unnoticed. The
mismatch message names both protocol versions but not the executable's path.
The extractor checks unknown request keys before the protocol number. The
last two are stage 1 work. A run-time identity check is decision 9.

### Hosts

| Host | Extractor build | State |
|---|---|---|
| macOS ARM64 | Official LLVM 22 static libraries | Builds, tests pass, full comparison run |
| Linux ARM64 | Official LLVM 22 static libraries, GCC or Clang | Builds, tests pass, full comparison run. Needs the host's libstdc++ with `GLIBCXX_3.4.30`, glibc 2.34 and zlib |
| Windows ARM64 | clang-cl with LLVM 22 | Builds, tests pass, sample comparison run |
| Linux x86_64, Windows x86_64 | | Not built. Both are CI hosts. Set aside for now |
| Windows x86_64 with the GNU target | | Not built. CI runs it |
| macOS x86_64, musl hosts | | Not built. Not CI hosts |

CI runs the integration tests on Linux x86_64, Linux ARM64, macOS ARM64,
Windows x86_64 for the MSVC and GNU targets and Windows ARM64. The extractor
is built on three of these.

### System headers and the SDK

Today the engine asks an installed clang for the C++ search paths and passes
them as `-isystem`. The extractor adds no include path, no target and no
sysroot. On macOS a Clang outside Xcode needs `-isysroot` for the SDK. The
comparison runs passed the engine's captured `-isystem` list, so the
extractor's own discovery has not run on any host. Whether Clang's driver
alone finds the headers on Linux and Windows is not verified. A run on a
machine with no installed clang would verify it. Deleting `clang-sys` in
stage 8 removes today's discovery. Decision 8 picks the replacement.

### What users pass today and what happens to it

| Today | With the extractor |
|---|---|
| `LIBCLANG_PATH`, `LLVM_CONFIG_PATH` | Not read by the Clang frontend. Still read by the bindgen frontend until stage 8 |
| `CLANG_PATH`, `CXX` | Still read for preprocessing, repro cases and `tools/reduce` |
| Extra clang arguments on the builder and `BINDGEN_EXTRA_CLANG_ARGS` | Builder arguments go to the extractor unchanged. A real Clang driver receives them, not libclang, so flags such as `-o`, `-MD` or `-fplugin=` act. Which ones LibTooling ignores is not verified. The environment variable is read under a new name, not chosen yet. The old name is honoured for one release. The rule "the first of the three variables that is set wins" carries over |
| Target for cross builds | Set aside for now |
| The standard library and SDK headers | Decision 8. On Windows this needs an installed Visual Studio or SDK, as today |
| docs.rs builds | Not verified. docs.rs runs build scripts offline. A crate whose build script calls `autocxx-build` would need an extractor there or a skip under `docsrs`. A docs.rs build of such a crate would verify it |

### Build-script environment and reruns

`autocxx-build` emits `cargo:rerun-if-env-changed` for a fixed list:
`CLANG_PATH`, `CXX`, `LIBCLANG_PATH`, `LD_LIBRARY_PATH`, `LLVM_CONFIG_PATH`,
`BINDGEN_EXTRA_CLANG_ARGS` with its target variants, `CPATH`,
`CPLUS_INCLUDE_PATH` and named `AUTOCXX_` variables. A unit test spells the
list out.

- The list gains `AUTOCXX_CLANG_PATH`, the frontend variable and the new
  arguments variable.
- An extractor replaced on disk must regenerate bindings. The list watches
  variables, not files, so the extractor's path is also emitted as
  `rerun-if-changed`.
- `PATH` is absent on purpose.
- The extractor inherits the environment. Clang's driver reads `SDKROOT`,
  `INCLUDE` and others. `SDKROOT` is not on the list today.

### Continuous integration

| Job | Under the proposal |
|---|---|
| A new extractor job per host | Builds the extractor, runs the client's tests, publishes the executable as a build artifact. Needs a `ci:` label, a gate entry and planner self-test updates |
| Integration test matrix | Every leg that runs the Clang frontend downloads the artifact for its host. Windows x86_64 and Linux x86_64 have none yet |
| Forced-wrapper jobs | A second mode of the suite. The test list and the output comparison cover both modes |
| libclang version matrix | Still guards the bindgen frontend until stage 8. It does not guard the extractor. A guard for LLVM upgrades of the extractor belongs to decision 10 |
| Examples | Every example is its own cargo project and needs the extractor in its step. The LLVM example parses the distribution's LLVM headers with Clang 22, which is not verified |
| Book site | The book preprocessor runs every snippet through the engine. It needs an extractor |
| MSRV fixtures | Generate code, so they need an extractor |
| Sanitizer jobs | The extractor runs as a child process, so the address sanitizer covers none of it. No C++ sanitizer job exists |
| Coverage | `cargo-llvm-cov` does not measure the extractor's C++ |
| `patch-series`, `minimal-versions`, `public-api` | `patch-series` goes at stage 8. `public-api` flags the stage 5 error variant |

Building the extractor needs an LLVM 22 archive per host. On Linux ARM64 the
archive is 1.77 GB and unpacks to 11.8 GB. CI has no cache for such a
download today (decision 17).

## Errors and diagnostics

**Today.** Bindgen collects every diagnostic of severity error into
`BindgenError::ClangDiagnostic` and the unit fails. Warnings go to stderr
with a `clang diag:` prefix, not as `cargo:warning`. The engine reports
`Error::Bindgen`, whose message names bindgen and does not include the
diagnostic. Probe failures are recognised by matching diagnostic line numbers
against the pasted probe text.

**With the extractor.** The client reports a missing executable, a spawn
failure, a timeout, a crash with its stderr, a malformed response, a protocol
mismatch, a driver error, a fatal error and a refusal. A response with Clang
errors is `partial`. The client returns it as `Error::Partial` unless the
request allowed partial results. `Error::Partial` still carries the graph.
Diagnostics carry a phase and an attribution to request items, which replaces
the line matching. They carry one location each, with no ranges and no
include stack.

**The policy is strict.**

- A fatal error fails the unit with Clang's text.
- A Clang error not caused by a request item fails the unit with Clang's
  text. This is today's behaviour.
- A failure to complete something a directive named, such as `concrete!`,
  fails the unit. The message names the directive.
- A failure to complete something the engine asked for by itself refuses
  that item only. Clang's message becomes the refusal note. The unit goes on.
- A declaration left invalid by a failed completion is marked. Everything
  that depends on it is refused, followed transitively. The check lives in the
  IR-1 reader, which already walks each declaration's types.
- The engine never asks for a partial answer. It never sets `allow_partial`.
  It reads the graph from `Error::Partial` and applies the rules above by each
  error's attribution.
- Warnings go to stderr as today.

Other changes for users:

- A missing header is a fatal error. The message does not list the include
  directories.
- A crash shows LLVM's stack dump. It does not name the selector or unit that
  caused it. Finding it means removing selectors by hand.
- The default deadline is 120 seconds for the whole exchange. The bindgen
  path has none. A timeout kills the process group and leaves no result.
  Whether users can set it is decision 16.
- Error texts change. Tests assert some of clang's own wording and many
  refusal notes that name bindgen. The probe error variants keep their names
  only if decision 12 keeps them.
- `no_ast` and `unstable_state` have never been produced. Their handling is
  untested.

## Coexistence and rollback

During stages 5 to 7 both frontends are in the engine.

- **Granularity.** The rule is one frontend per unit. The builder setting
  applies to every unit the builder makes. `autocxx-gen` can choose per
  invocation. The macro has no directive for it. Decision 11.
- **What is compiled in.** Every user links bindgen, its libclang loader,
  the client and `serde_json`. `static` links libclang even when only the
  Clang frontend runs. Without a feature that compiles bindgen out, "no
  bindgen in the tree" cannot be tested before stage 8. Decision 11.
- **The observer.** After stage 3 the observer records from the neutral
  parse result during bindgen runs. Under the Clang frontend it has nothing to
  compare. It goes in stage 8.
- **The bindgen path.** Its patches still need rebasing when the libclang
  matrix moves to a new LLVM. CI tests libclang 23 today.
- **Rollback.** Until stage 8 a user goes back by selecting bindgen. After
  the flip the extractor becomes a permanent obligation.
- **Forks and packagers.** Anyone who builds the engine for its bindgen loses that
  at stage 8. So does anyone who carries bindgen patches of their own.

## What gets deleted

Retiring bindgen removes about 20,000 lines of patches. The engine files in
the table below hold about 25,000 lines, not all of which go. The engine's
source tree is about 124,000 lines including inline tests. Analysis and the
two code writers stay.

| What | Where | Size | Deleted in stage |
|---|---|---|---|
| Rewriting of bindgen's generated module | `codegen_rs/bindgen_sanitizer.rs`, `codegen_rs/tidy.rs` | 5,801 lines | 2 for most, the rest with the record writer (decision 14) |
| Marker decoding outside the reader | parts of `parse/specializations.rs`, `parse/function_signatures.rs` and their users | part of about 8,600 lines | 3, the rest in 8 |
| Probe and typedef text builders | `iterable_probe.rs`, `concrete_probe.rs`, layout probes | about 1,900 lines plus the layout probes | 4 lowers them into the reader, 8 deletes them |
| The bindgen reader | `parse/parse_bindgen.rs`, `parse/parse_foreign_mod.rs`, `parse/anonymous_namespaces.rs`, `parse/shadowed_types.rs` | about 4,500 lines | 8 |
| The callbacks | `parse_callbacks.rs` | about 4,600 lines | 8 |
| Printed-type-text reading | `clang_type_text.rs` and its corpus | about 1,900 lines | 8 |
| Bindgen configuration | the builder setup in `lib.rs` | not counted | 8 |
| Target selection | `clang_target.rs`, 712 lines | | Target policy set aside for now. Not deleted until it is settled |
| The dependency | the submodule, 141 patches, the patch applier in `build.rs`, the patch checker tool, the vendored copy for publishing and its licence note | about 20,000 patched lines | 8 |
| `clang-sys` | `engine/Cargo.toml` and the search-path code | | 8, after decision 8 replaces the discovery |
| The parity observer and comparer | `parity_facts.rs`, `tools/clang-parity` | 685 lines plus the tool | 8, once there is nothing left to compare |

### Housekeeping at stage 8

- Workflows: the `patch-series` job, the bindgen flattening and vendoring
  steps in `release.yml`, the submodule steps in `minimal-versions.yml`, the
  `test-libclang` job with its label in the CI planner and its gate entry.
- Release: `tools/publish-all.sh`, `.gitmodules`, the vendoring switch
  `AUTOCXX_VENDOR_BINDGEN`.
- Manifests: the `include` list and the licence `(MIT OR Apache-2.0) AND
  BSD-3-Clause` in `engine/Cargo.toml`. Version pins that exist only because
  bindgen asks for them. The cfgs `engine/build.rs` sets for the vendored
  bindgen.
- Documents: the README licence exception, `CONTRIBUTING.md`, the patch
  workflow in the book, the clone with `--recursive`.
- The rerun list and its unit test.
- The log filter for `autocxx_engine::vendored_bindgen` in the test harness
  and the coverage ignore pattern.

### Public surface

| Item | Change | When |
|---|---|---|
| `Error::Bindgen` and `BindgenError` | A frontend-neutral error variant is added in stage 5, a breaking change. The bindgen variant is deprecated at the flip and removed with bindgen | 5, 7, 8 |
| `Error` and `BuilderError` | Made `#[non_exhaustive]` or not (decision 12) | 5 |
| Probe error variants | Kept, merged or reworded (decision 12) | 5 |
| `runtime` and `static` features | Kept as empty features for one release after deletion, then removed | 8 |
| `Builder::extra_clang_args` | Kept. The arguments go to the extractor | No change |
| `make_clang_args`, `get_clang_path`, `preprocess` | Used by `tools/reduce`. Kept, renamed or deprecated (decision 12) | 8 |
| `BINDGEN_EXTRA_CLANG_ARGS` | Read under a new name. The old name is honoured for one release | 5, 8 |
| `LIBCLANG_PATH`, `LLVM_CONFIG_PATH` | No longer read | 8 |
| Directive spellings and generated names from bindgen | Decision 13 | 7 or 8 |
| Book and README | Install steps, bug reporting advice, the contributor workflow, refusal-note anchors and every page that says bindgen does something | 6, 7 |

Removing public items is a breaking change. It lands in a release whose
notes say so, never in a patch release. The repository has no changelog
file. Release notes live with the GitHub release.

## Pitfalls

Each pitfall below has been seen in the proof of concept or follows directly
from the inventory above.

| Pitfall | Where it bites | What the proposal does about it |
|---|---|---|
| A storage size smaller than Clang's | Rust allocates the object and C++ writes past the end | Size and alignment assertions on both sides for every byte-array type, mandatory and not switchable |
| The parse result still carries a bindgen habit after stage 3 | The IR-1 reader has to imitate bindgen and the imitation is wrong in corners | Stage 3 ends with a check that no marker type and no flattened name is visible after the reader. The check is a test, not a review |
| The two frontends disagree and the engine was depending on the wrong answer | Special members: 1,234 rows differ in the full comparison, 417 of them from one engine defect | The derivation moves into the bindgen reader in stage 3. Under the Clang frontend the fact is read. Each resulting output difference is listed with its C++ rule |
| A late need forces a second parse | The engine learns some needs only after the first answer | Stage 4 makes every need known up front a request item. The harness reports round trips per unit so a regression is visible |
| One failed instantiation ends the unit | Seen in the comparison | A failure in an engine request refuses that item only. A failure in a directive's request fails the unit and names the directive. A Clang error that is fatal by default, such as template recursion depth, still ends the unit. See [limits-and-next.md](limits-and-next.md) |
| The extractor and the build disagree about the target | Layout facts for the wrong ABI, silently | The response echoes the target. The target triple policy is set aside for now |
| Standard library or SDK headers differ from what the build's compiler uses | Layout of standard types differs between libc++ and libstdc++ and between versions | Decision 8. The response reports the resource directory and the include search paths so a mismatch can be diagnosed |
| User arguments reach a real Clang driver | A plugin or an output flag acts during the build | Not verified which flags LibTooling ignores. Decision 15 |
| Process start cost on Windows | 284 ms on the first start of a new copy and about 50 ms afterwards, measured | One process per unit. A persistent session for many units is decision 16 |
| A killed or hung extractor | A build that never ends | A deadline per request. On timeout the whole process group or job object is killed. See [client.md](client.md) |
| Several build scripts run extractors at once | Memory, about 115 MB per extraction in one measured case | Not measured for parallel builds |
| Platform coverage of the extractor is narrower than libclang's | Users on a host without an extractor | Distribution is set aside for now. The bindgen frontend stays selectable until stage 8. Stage 8 does not start while a supported host lacks an extractor |
| Two large changes in flight at once | Stage 2 touches code generation broadly | Stage 2 is split by kind of item and each part is its own change |

### What stays as hard as it is today

The engine's own analysis is not made simpler by the frontend alone: overload
naming, wrapper decisions, ownership and the cxx bridge are unchanged. What
disappears is the layer that recovers C++ facts from Rust text.

## Set aside for now

These topics are not worked on now. Today's state:

- **Target triple policy.** The engine passes `--target` only for Windows
  targets (`clang_target.rs`). Elsewhere clang's native default applies. The
  extractor adds no target and defaults to the triple it was built for.
- **Publishing and distribution.** `autocxx-clang` is `publish = false` and
  the extractor's C++ source is in no published crate. No release archive,
  install command or cache exists. Current executables are 30 to 60 MB plus
  16 MB of builtin headers. Their compressed size is not measured. Licence
  notices for a binary package are not assembled.
- **Builds for Linux x86_64 and Windows x86_64.** None exists. Both are CI
  hosts, so the Clang frontend cannot run there yet. Stage 7 needs them,
  because it runs the test list on every CI host.

## Decisions needed

Seventeen decisions order the work. A recommendation is given only where
the evidence supports one.

| # | Decision | Options | Recommendation |
|---|---|---|---|
| 1 | The interface between frontends and engine | A fact trait. IR-1 everywhere. A per-fact mix. The parse result as the seam | The parse result as the seam, one frontend per unit |
| 2 | Where the IR-1 model types live | In the client crate, with the engine depending on it. In a separate model crate. A copy inside the engine | In the client crate. The reader is the only engine module that sees them, so a separate crate buys nothing yet. The engine then links `process-wrap` and `serde_json` |
| 3 | A POD type whose shape the record writer does not handle | Refuse the type as today. Fall back to byte-array storage with accessors. If a type plain today falls back: accept the change in a minor release, or keep it plain | Fall back. It is always correct and the note says which member caused it. Whether any type plain today falls back is not verified |
| 4 | When the proof-of-concept code reaches main | Before stage 2, as an unwired crate with its CI job. Only at stage 5, together with the reader | Before stage 2. The crate is not wired into the engine, the CI job protects it from rot and stage 5 becomes a small diff |
| 5 | How long bindgen stays selectable after the flip | Deleted in the same release. Kept for one release. Kept until every supported host has an extractor | One release. Not deleted while a supported host lacks an extractor |
| 6 | What "the suite passes under the Clang frontend" means | Tests green only. Tests green plus a per-unit diff of generated output against a checked-in list of allowed classes. Plus run-time checks. Unit of the test list: test function or unit. Modes, channels and hosts it covers. The fingerprint mode extended for CI or a new tool | Tests green plus the output diff, in both modes. Test status alone misses weak assertions |
| 7 | How the engine states its selection | Request forms for "all outside system headers", "all in a namespace" and "operators of these classes". A first request that lists names, then a full one. Selectors from the directives with a wide closure, filtered afterwards | None yet |
| 8 | Who finds system headers and the SDK | The extractor's driver alone, with `-isysroot` on macOS. The engine asks the build's own C++ compiler and passes `-isystem`. The engine keeps asking an installed clang | None yet. Asking the build's compiler matches the headers the generated code compiles against. Not tried |
| 9 | How the extractor is identified at run time | Protocol number only, as today. Plus `tool.version` against the crate version and the LLVM version. Plus a digest of the executable. Whether the identity enters the rerun key | Compare `tool.version` with the crate version. The protocol number alone lets another release through |
| 10 | LLVM version policy over time | Exactly 22 until a documented bump. A small range per release. The current and previous major. What a user does whose headers need a newer Clang. How a bump is guarded in CI | None yet |
| 11 | Frontend switch granularity and compiling bindgen out | Per builder, per unit or per process. A default-on cargo feature that compiles bindgen in, separate from the switch. Name of the environment override | None yet. A feature to compile bindgen out is the only way to test "no bindgen in the tree" before stage 8 |
| 12 | Which public API survives and how errors change | Keep, rename or deprecate `get_clang_path`, `preprocess`, `make_clang_args`. Make `Error` and `BuilderError` `#[non_exhaustive]` in the stage 5 release. Keep the probe error variants with new causes or merge them into one request-status error. New name for `BINDGEN_EXTRA_CLANG_ARGS` | Make both enums `#[non_exhaustive]` in the release that adds the neutral variant. That release is breaking anyway, so later variants become free |
| 13 | User-visible spellings that come from bindgen | Accept `Outer_Inner` in directives and keep `_bindgen_original`, `mod bindgen` and the book anchor forever. Accept both forms and deprecate the old. Remove at the flip. Same for refusal-note wording | None yet |
| 14 | Source of POD record facts for the stage 2 writer | Wait for IR-1 and land the writer with stage 5. A bindgen patch that reports data size and base offsets. A writer on main for records without bases | None yet |
| 15 | What of the user's arguments reaches the Clang driver | Everything, as today with libclang. A filter that rejects flags such as `-fplugin=`, `-Xclang -load`, `-o` and `-MD` | None yet. Which flags LibTooling already ignores is not verified |
| 16 | Performance measures | A deadline setting on the builder and the environment. A response cache keyed by extractor, request and header contents. A persistent session for many units. Now or later | None yet. No timings over the corpus exist |
| 17 | How CI gets an extractor | Build from source per host with a cached LLVM archive. Build from source per host without a cache | None yet |

### Already decided

- A standalone Clang tool is the direction, with no intermediate step on
  unpatched bindgen.
- Non-POD classes are stored as an aligned byte array sized by Clang.
- The engine writes `#[repr(C)]` records itself.
- LLVM 22 is the only supported version. `compat.h` is the one place for
  version differences.
- The proof of concept is polished before integration starts.
- Standard types are found by name, not substituted in C++. The pasted
  prelude with `rustbindgen replaces=` goes away under the Clang frontend.
  See [Selection and substitution](#selection-and-substitution).
- `rustbindgen` annotations in user headers are not carried over. The reader
  stops with a message naming `opaque!` or `block!`.
- The error policy is strict. See [Errors and
  diagnostics](#errors-and-diagnostics).
