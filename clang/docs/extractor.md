# The extractor

The extractor `autocxx-clang` is a C++17 program on Clang's LibTooling. It
parses one header once, runs the Sema work the request needs and reports the
declarations and types the selection uses. This page explains how it works,
file by file. It also shows how to build and run it by hand.

## Contents

- [Files](#files)
- [One run](#one-run)
- [The synthetic main file](#the-synthetic-main-file)
- [Compiler arguments](#compiler-arguments)
- [Resource directory](#resource-directory)
- [Passes and the settled state](#passes-and-the-settled-state)
- [Selection and closure](#selection-and-closure)
- [Selectors](#selectors)
- [Completeness by use](#completeness-by-use)
- [Implicit members and exception specifications](#implicit-members-and-exception-specifications)
- [Instantiations](#instantiations)
- [Constants and macros](#constants-and-macros)
- [Types and spellings](#types-and-spellings)
- [Files and locations](#files-and-locations)
- [Diagnostics and attribution](#diagnostics-and-attribution)
- [Deterministic output](#deterministic-output)
- [Clang and LLVM APIs used](#clang-and-llvm-apis-used)
- [LLVM 21 and 22](#llvm-21-and-22)
- [Building](#building)
  - [macOS ARM64](#macos-arm64)
  - [Linux ARM64](#linux-arm64)
  - [Windows ARM64](#windows-arm64)
  - [Builtin headers in captured arguments](#builtin-headers-in-captured-arguments)
- [Running by hand](#running-by-hand)

## Files

| File | Lines | Contents |
|---|---|---|
| [`CMakeLists.txt`](../extractor/CMakeLists.txt) | 111 | Build: LLVM version check, version string, resource directory default, compiler flags, the DIA SDK on Windows, libraries, `libLTO` on macOS |
| [`src/main.cpp`](../extractor/src/main.cpp) | 415 | Entry point, command line, request set-up, the Clang invocation, status and response envelope, timing |
| [`src/request.h`](../extractor/src/request.h), [`src/request.cpp`](../extractor/src/request.cpp) | 83, 232 | Request struct, strict JSON reading, name normalisation and grouping |
| [`src/session.h`](../extractor/src/session.h) | 165 | `Collector` (diagnostics), `FileTable`, `MutationCounter`, `Session` (state of one run) |
| [`src/extract.cpp`](../extractor/src/extract.cpp) | 1853 | The `Extractor`: passes, closure, every fact, types, selectors, instantiations, constants, macros, overload sets, files |
| [`src/compat.h`](../extractor/src/compat.h) | 64 | The three places where LLVM 21 and 22 differ |

## One run

`main()` in `main.cpp`:

1. Installs LLVM's stack trace printer for crashes.
2. Dispatches on the first argument: none reads stdin, `version` prints the
   versions, `extract` reads options. See [protocol.md](protocol.md#command-line).
3. Parses the request (`parseRequest` or `cli`). Any failure is a refusal.

`run()`:

1. Compares the protocol number.
2. Takes the current directory when `working_dir` is empty.
3. Builds an `InMemoryFileSystem` for the in-memory input, the request's
   `files` and the synthetic main file. It is layered over the real file
   system with an `OverlayFileSystem`. The overlay's working directory is set
   to `working_dir`. Failure is `bad_request`.
4. For an on-disk input, checks that the file exists. Failure is
   `input_not_found`.
5. Picks the resource directory and builds the argument vector.
6. Runs a `tooling::ToolInvocation` with an `ASTFrontendAction`. Diagnostics
   go to the session's `Collector`. The invocation's own result is ignored,
   because a driver error still returns success.
7. The AST consumer's `HandleTranslationUnit` records the parse time and
   builds the file table. It stops there after a fatal error or a driver
   error. Otherwise it switches the diagnostic phase to `extraction` and
   calls `extractGraph`.
8. Turns the collected diagnostics into JSON, counts unattributed errors and
   picks the status. See [protocol.md](protocol.md#error-codes).
9. Writes the response and, when asked, the timing line.

## The synthetic main file

Clang does not parse the header directly. It parses
`<working_dir>/__autocxx_request__.cpp`, an in-memory file:

```cpp
#include "<absolute header path>"
using __autocxx_inst_0 = <instantiation 0>;
using __autocxx_inst_1 = <instantiation 1>;
#ifdef NAME0
[[maybe_unused]] static const auto __autocxx_const_0 = (NAME0);
#endif
```

- Line 1 includes the header.
- One line per instantiation follows, in normalised order.
- Three lines follow per constant whose name is an identifier. A qualified
  constant such as `ns::V` gets no lines. It is looked up as a variable.
- Every synthetic line is remembered with the request item it belongs to.
  A diagnostic on that line is attributed to the item.

The file has origin `synthetic` in the file table. It is never in the
dependency list. It gets a file id only when a location names it.

## Compiler arguments

The argument vector is:

```text
<exe> -fsyntax-only -x c++ -fno-delayed-template-parsing
      [-std=c++17] [-resource-dir=<dir>] <request args...> <synthetic main file>
```

- `-std=c++17` is added only when no argument starts with `-std=`, `--std=`,
  `/std:` or `-std:`.
- `-fno-delayed-template-parsing` is always added. The comment in
  `main.cpp` gives the reason: the MSVC target defaults to delayed template
  parsing, which leaves template bodies unparsed.
- `-resource-dir=` is added when a resource directory was chosen.
- Everything else comes from the request in order. The extractor adds no
  include path, no target and no sysroot.

## Resource directory

`pickResourceDir` takes the first that applies:

1. The request's `resource_dir`.
2. `<directory of the executable>/../lib/clang/<LLVM major>`, if it contains
   `include/stddef.h`. That is how Clang's own driver lays it out.
3. The build default `AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR`:
   `${LLVM_LIBRARY_DIR}/clang/<major>` of the LLVM it was built against.

The choice is reported as `tool.resource_dir`. A refusal reports an empty
string.

Per host:

| Host | Behaviour |
|---|---|
| macOS ARM64 | The build default is `<prefix>/lib/clang/<major>`. After the LLVM folder moves, builtin headers such as `stddef.h` are not found. Pass `resource_dir` in the request or build again |
| Linux ARM64 | The build default is the archive's `lib/clang/22`. A copy beside the program, as `<dir>/bin/autocxx-clang` and `<dir>/lib/clang/22/include` (16 MB), is used instead and the program then runs with the archive removed. With neither, `<string>` fails with `'stddef.h' file not found` and the status is `error` |
| Windows ARM64 | Found beside the executable as `<exe dir>\..\lib\clang\22`, else the build default. The build default is reported with `/` separators, the directory found beside the executable with `\` |

## Passes and the settled state

Reading facts can change the translation unit. Declaring implicit members
adds declarations. Completing a specialization instantiates a class. After a
change, later lookups can see members and conversions that were not visible
before. So the extractor does not report the first walk. It repeats walks
until one changes nothing.

`extractGraph` in `extract.cpp`:

1. Installs `MutationCounter` as the `ASTMutationListener`. It counts these
   callbacks: `CompletedTagDefinition`, `AddedVisibleDecl`,
   `AddedCXXImplicitMember`, the three `AddedCXXTemplateSpecialization`
   overloads (class, variable and function templates),
   `ResolvedExceptionSpec`, `DeducedReturnType`,
   `CompletedImplicitDefinition`, `InstantiationRequested`,
   `VariableDefinitionInstantiated`, `FunctionDefinitionInstantiated`,
   `DefaultArgumentInstantiated` and `DefaultMemberInitializerInstantiated`.
2. For pass 1 to 16, builds a fresh `Extractor` that shares one `Carry` and
   calls `walk()`.
3. `walk()` reads the target, then the instantiations, then the selectors,
   then the constants. After each list it drains the queue of declarations to
   emit.
4. After the walk, every pending specialization is completed with
   `Sema::RequireCompleteType`. Pending means: selected or used by value, no
   definition, not dependent, not yet attempted.
5. The pass is quiet when the number of Sema actions and the mutation count
   both stayed the same.
6. A quiet pass is reported only if `consistent()` holds: every record row's
   `complete` equals Clang's state now.
7. If pass 16 is not reported, the session is marked unstable. The response
   is the refusal `unstable_state`.

### The gate for state-changing actions

Every Sema action goes through `Carry::act(kind, subject)`. It returns true
only the first time for a pair, so each action runs once per run, across all
passes. The kinds:

| Kind | Action | Subject |
|---|---|---|
| `ForceMembers` | `Sema::ForceDeclarationOfImplicitMembers` | The record definition |
| `ResolveSpec` | `Sema::ResolveExceptionSpec` | The function's canonical declaration |
| `Complete` | `Sema::RequireCompleteType` on a specialization | Its canonical declaration |
| `Instantiate` | `Sema::RequireCompleteType` on a requested instantiation | Its typedef |

`Carry` also keeps what each action gave: completed specializations with
success or failure, forced records, resolved functions and the result of
each instantiation. These become the `sema` counts.

Every action runs inside an `Attributing` scope. A diagnostic it raises is
attributed to the declaration, instantiation or constant it ran for.

## Selection and closure

`need(decl, reason, from, selected, member_of_full)` is the one way a
declaration enters the graph:

1. The declaration is keyed by its definition for a tag declaration with a
   definition, otherwise by its canonical declaration. Redeclarations share
   one row.
2. A new declaration gets the next id and is queued for emission.
3. It is `full` when it is selected, a member of a full record, the closure
   is `reachable` or it is not in a system header. Otherwise it is
   `reference`.
4. A later need that is a selection or a membership upgrades a `reference`
   entry to `full` and queues it again. The row is emitted again and
   overwritten.
5. The reason `{reason, from}` is added unless the same pair is there. At most
   four are kept. Further distinct reasons are counted in `more_reasons`.

What a full declaration pulls in:

| From | Pulls in | Reason |
|---|---|---|
| Any declaration | Its enclosing declaration | `parent` |
| A full complete record | Methods, special members | `member` (as members of a full record) |
| A full complete record | Base classes | `base` |
| A full complete record | Nested tags and typedefs that are not private | `nested` |
| A full complete record | Targets of its using-declarations | `using_member` (as members of a full record) |
| A full complete record | Inherited members and their declaring classes | `inherited_member`, `inherited_from` |
| A method | Methods it overrides | `overridden` |
| A specialization | Its template | `template` |
| A type use | Records and enums it names | `type_use` |
| A type use | Typedefs it names | `alias_use` |
| A type use | Alias templates | `template` |
| A template argument | Declarations and templates it names | `template_argument` |
| A member pointer type | Its class | `member_pointer_class` |
| A by-value use | The record stored | `by_value` |
| A selected alias | The tag type it names, as full | `alias_target_selected` |

A user-header declaration is always full when something reaches it. A
system-header declaration that nothing selected is a `reference`: identity,
layout and traits. With `closure: reachable` every declaration reached is
full, so a system class's members are followed too.

Measured on a header that includes `<string>` and selects one class:
`selected` gave 16 declarations, 16 types and 17,943 bytes.
`reachable` gave 951 declarations, 480 types and 1.19 MB. In `reachable` all
54 records were full. The Sema counts were 48 forced records, 5 completed
specializations and 3 passes.

## Selectors

`Extractor::lookup` resolves a normalised selector:

1. Splits it at top-level `::`. `<…>` and `(…)` nest.
2. Starts at the translation unit.
3. A component `(anonymous namespace)` steps into the anonymous namespace of
   the current scope. It cannot be the last component.
4. Every other component must be an identifier. An operator name such as
   `operator==` is refused with `component 'operator==' is not an identifier`.
5. A non-last component uses `Sema::LookupQualifiedName` with
   `LookupNestedNameSpecifierName`. It must give a single result. Namespace
   aliases are followed. A typedef to a tag type is followed to the tag. The
   scope steps into the definition when there is one.
6. The last component tries `LookupOrdinaryName`, then `LookupTagName`. The
   first non-empty result is the answer. An ambiguous result is
   `ambiguous` with every candidate.

After lookup:

- A using-declaration shadow is followed to its target. The result gets a
  `via` entry with the shadow's location.
- A function template is replaced by its templated function.
- A selector containing `<` is not looked up. It is answered by the
  instantiation of the same spelling: `matched` when that instantiation is
  complete, otherwise `unmatched` with
  `the specialization could not be instantiated`.

Lookup through using-directives, inline namespaces and namespace aliases
works because it is Sema's own lookup. Measured: `In` and `v1::In` both found
a class in an inline namespace `v1`. `b::g` through a using-declaration found
both overloads with two `via` entries. `c::T` with two using-directives to
namespaces that both declare `T` was `ambiguous` with both candidates.

Unmatched reasons, verbatim:

| Reason | When |
|---|---|
| `no anonymous namespace here` | `(anonymous namespace)` where none is, or as the last component |
| `component '<c>' is not an identifier` | An operator name or other non-identifier |
| `scope '<c>' not found or ambiguous` | A non-last component with no single result |
| `'<c>' is not a scope` | A non-last component that is no declaration context |
| `no declaration named '<c>'` | The last component found nothing |
| `empty selector` | Not reachable through normalisation |
| `the specialization could not be instantiated` | A selector with `<` whose instantiation failed |

## Completeness by use

Records carry two independent facts: `detail` (how much the graph holds) and
`required` (what its uses need).

- A record is `required: layout` when it is selected or something stores it
  by value: a field, a base, a variable, a parameter or return of a full
  function. `storedByValue` follows arrays to their element type.
- Otherwise it is `required: declaration`.

A `layout` requirement on a class template specialization without a
definition makes it pending. After the walk the extractor completes it with
`RequireCompleteType`. The outcome is `completion`:

| Value | When |
|---|---|
| `not_needed` | Not required and not completed |
| `already_complete` | Required and already complete |
| `completed` | The extractor completed it |
| `failed` | Completion raised an error |
| `unavailable` | Required, incomplete, no completion attempted, for example a plain forward declaration |

`RequireCompleteType` instantiates the class definition: fields, bases and
member declarations. It does not instantiate member function bodies. An error
during completion is attributed to that one declaration and marks it invalid.
The status stays `ok` unless the error count reaches Clang's error limit. Then
Clang emits a fatal error and the whole response becomes `fatal_error`. See
[results.md](results.md#extractor-defect-a-fatal-error-during-extraction).

The acceptance tests `completeness_behind_a_pointer`,
`completeness_by_value_in_both_orders` and `failed_completion_stays_local`
in [`clang/tests/acceptance.rs`](../tests/acceptance.rs) cover this.

## Implicit members and exception specifications

For a record that is full, complete, a C++ record, not dependent and not
invalid, the extractor calls `Sema::ForceDeclarationOfImplicitMembers` once.
Then `implicit_members_declared` is true and `special_members` lists the six
slots. See [ir1.md](ir1.md#special-member-slots).

For a function in a full entry whose specification is `EST_Unevaluated` or
`EST_Uninstantiated`, the extractor calls `Sema::ResolveExceptionSpec` once.
The resolved prototype gives the specification kind and the `noexcept`
answer. `noexcept` is `FunctionProtoType::canThrow() == CT_Cannot`, or
unresolved while the specification is unevaluated, uninstantiated, unparsed
or dependent.

Both run inside the walk. The pass in which they ran is not reported. The
next pass reads the declared members and resolved specifications.

## Instantiations

Each requested spelling is a line `using __autocxx_inst_N = <spelling>;` in
the synthetic main file, so Clang parses it as a type.

During the walk:

1. The extractor looks up `__autocxx_inst_N`. If it is not a single valid
   typedef, the instantiation is `failed` with
   `the spelling did not name a type`.
2. Otherwise, once per run, it calls `RequireCompleteType` on the typedef's
   underlying type inside an attribution to the instantiation.
3. `complete` or `failed` with `the type is incomplete after instantiation`.
4. The type gets a row. The tag declaration, if any, is needed as full with
   reason `instantiated`.

Measured: `Arr<float>` was complete. `Bad<int>`, whose class body has a
failing `static_assert`, was failed. The error was in phase `extraction`,
attributed to that instantiation. The declaration was marked invalid and the
status stayed `ok`. `Nope<int>` for an undeclared template failed with
`the spelling did not name a type`. Its parse error was attributed to the
instantiation by its synthetic line.

## Constants and macros

For constant `I` with name `NAME`:

1. Look up `__autocxx_const_I`. It exists when `NAME` is an identifier and a
   macro of that name was defined at the end of the header.
2. If not found, look `NAME` up as a qualified name.
3. If the result is a single variable with an initializer: the source is
   `macro` for step 1 and `variable` for step 2. The initializer is evaluated
   with `Expr::EvaluateAsRValue`. Success is `evaluated` with the value
   printed by `APValue::getAsString` and the unqualified type. Failure is
   `not_constant`.
4. Otherwise the preprocessor is asked for a macro `NAME`. A function-like
   macro is `function_like_macro`. Another macro is `not_constant`. No macro
   is `not_found`.

So a variable without an initializer is `not_found`, even when it is
declared. This was measured with `extern const int W;`.

The macro list holds every macro whose definition is in a real file that is
not a system header. Builtin macros are left out. It is sorted by name before
locations are read, so file ids do not depend on hash order. Tokens are
joined with one space.

## Types and spellings

`typeId(QualType, from)` makes the row for a type:

1. `collapse()` strips sugar that carries no fact. The table is in
   [ir1.md](ir1.md#sugar-that-collapses).
2. The canonical type gets its row first.
3. `shapeOf()` builds the shape. Component types get their rows on the way,
   so every row is built only from earlier rows.
4. The row is deduplicated as described in
   [ir1.md](ir1.md#row-deduplication).

Spelling choices:

| Where | How it is spelled |
|---|---|
| `Type::spelling` | `TypeName::getFullyQualifiedName` with the printing policy below. For a type that contains errors, `QualType::getAsString` |
| `TypeUse::spelling` | `QualType::getAsString` as written at the use |
| `Decl::display_name` | `NamedDecl::getNameForDiagnostic` with qualification |
| `Decl::qualified_name` | `getQualifiedNameAsString`. Clang's printer leaves out inline namespaces: `v1::In` was reported as `In` |
| Template template argument | `TemplateName::print` |
| Opaque template argument | `TemplateArgument::print` |

The printing policy is the context's policy with `SuppressTagKeyword` set, so
`struct A` prints as `A`.

A known side effect: an anonymous record's name in a spelling contains its
location as Clang prints it, an absolute path. A spelling such as
`(unnamed struct at /…/header.h:3:5)` then depends on the machine.

## Files and locations

`buildFiles` runs once, after the parse:

1. Candidate prefixes: the working directory, the resource directory, the
   sysroot unless it is `/` and each user include directory of the header
   search options. Each is made absolute against the working directory.
2. For each file entry of the source manager, in order: every entry is an
   inclusion edge, even of a file entered before. A new file gets its
   absolute path, never canonicalised. The longest prefix that contains it
   wins. The rest becomes a `/`-separated relative path.
3. Origin is `synthetic` for the request file, `in_memory` for the input or a
   request file given in memory and `disk` otherwise.
4. With a dependency list requested, every file except the synthetic one gets
   an id in entry order.

Without a dependency list, a file gets an id when a location first names it.

On macOS with `-isysroot` the system headers were reported under
`include_dir` prefixes, not under `sysroot`. The system include directories
the driver adds are entries of the header search options too. They lie inside
the sysroot and are longer, so the longest-prefix rule picks them.

## Diagnostics and attribution

`Collector` is the `DiagnosticConsumer`. For each diagnostic it keeps the
level, the formatted message, the phase, the current attribution and the
file location.

Attribution:

- Sema work sets the attribution with an `Attributing` scope.
- A diagnostic without an attribution on a synthetic line takes that line's
  item.
- In the response a declaration attribution names the declaration's id from
  the reported pass, or `null` when the reported pass did not reach it.

Each error-level diagnostic attributed to a declaration marks that
declaration invalid in `invalid_decls`.

## Deterministic output

- Request lists are grouped and sorted before anything runs.
- The walk order is fixed. Ids follow first need.
- Maps keyed by pointers are used for lookup only and never iterated for
  output.
- `json::Object` is a hash table, so the first unknown request key is named
  in byte order.
- The LLVM JSON writer prints keys sorted.
- Macros are sorted before their locations assign file ids.

## Clang and LLVM APIs used

| Purpose | API |
|---|---|
| Running Clang | `tooling::ToolInvocation`, `ASTFrontendAction`, `ASTConsumer::HandleTranslationUnit`, `FileManager`, `FileSystemOptions` |
| Virtual files | `llvm::vfs::InMemoryFileSystem`, `llvm::vfs::OverlayFileSystem` |
| Sema work | `Sema::ForceDeclarationOfImplicitMembers`, `Sema::ResolveExceptionSpec`, `Sema::RequireCompleteType` |
| Lookup | `Sema::LookupQualifiedName`, `LookupResult` with `LookupNestedNameSpecifierName`, `LookupOrdinaryName`, `LookupTagName`, `LookupMemberName` |
| Inheritance | `CXXRecordDecl::isDerivedFrom` with `CXXBasePaths`, `CXXRecordDecl::MergeAccess` |
| Change detection | `ASTMutationListener`, `ASTConsumer::GetASTMutationListener`, `ASTContext::setASTMutationListener` |
| Layout | `ASTContext::getASTRecordLayout`, `ASTRecordLayout::getFieldOffset`, `getBaseClassOffset`, `getVBaseClassOffset`, `getDataSize` |
| Traits | `CXXRecordDecl::isAbstract`, `isPolymorphic`, `isTriviallyCopyable`, `isStandardLayout`, `isAggregate`, `canPassInRegisters` |
| Types | `QualType`, `ASTContext::getCanonicalType`, `getQualifiedType`, `getBaseElementType`, `getTypeSize`, `FunctionProtoType::canThrow` |
| Spellings | `TypeName::getFullyQualifiedName`, `PrintingPolicy`, `NamedDecl::getNameForDiagnostic` |
| Templates | `isSubstitutedDefaultArgument`, `ClassTemplateSpecializationDecl::getTemplateArgs` |
| Evaluation | `Expr::EvaluateAsRValue`, `APValue::getAsString` |
| Identity | `index::generateUSRForDecl` |
| Comments | `ASTContext::getRawCommentForDeclNoCache` |
| Macros | `Preprocessor::macros`, `getMacroInfo`, `getSpelling` |
| Files | `SourceManager::getLocalSLocEntry`, `getPresumedLoc`, `getExpansionLoc`, `getFileLoc` |
| Target | `TargetInfo`, `LangOptions` |
| Output | `llvm::json`, `llvm::outs`, `llvm::errs` |
| Crash reports | `llvm::sys::PrintStackTraceOnErrorSignal` |

## LLVM 21 and 22

Both CMake and `compat.h` refuse any other major version. `compat.h` holds
the three differences the sources need:

| Function | LLVM 21 | LLVM 22 |
|---|---|---|
| `recordType(C, RD)` | `ASTContext::getRecordType(RD)` | `ASTContext::getCanonicalTagType(RD)` |
| `unwrapNameSugar(P, Inner)` | An `ElaboratedType` unwraps to its named type | A `TagType` that is not canonical unwraps to its canonical type |
| `qualifierClass(U)` | `UsingDecl::getQualifier()` is a pointer that may be null | `getQualifier()` is a value with `getAsRecordDecl()` |

Both versions are linked and run. LLVM 21.1.8 and 22.1.8 were used on macOS
ARM64. LLVM 22.1.8 was used on Linux ARM64 (Ubuntu 25.10) and Windows 11
ARM64. The three branches give the same graphs on both versions.

One difference in output comes from Clang itself, not from `compat.h`.
Clang 22 prints an unnamed class as `(unnamed struct)` and a lambda as
`(lambda)` where Clang 21 printed `(anonymous struct)` and
`(anonymous class)`. Qualified names are taken from Clang's printer, so they
change with the version. See
[results.md](results.md#what-llvm-22-changes).

On Windows the current MSVC standard library refuses Clang older than 22.
An extractor built against LLVM 21 cannot parse it.

## Building

```sh
cmake -S clang/extractor -B <build dir> -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_PREFIX_PATH=<LLVM prefix>
cmake --build <build dir> --parallel 4
export AUTOCXX_CLANG_PATH=<build dir>/autocxx-clang
```

| Setting | Effect |
|---|---|
| `find_package(LLVM)`, `find_package(Clang)` | Required. LLVM 21 or 22, else a fatal CMake error |
| Version | Read from the first `version = "…"` line of the workspace `Cargo.toml` |
| `AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR` | `${LLVM_LIBRARY_DIR}/clang/<major>` |
| `AUTOCXX_CLANG_WERROR` (option, default `OFF`) | Warnings are errors: `-Werror` or `/WX` |
| Non-MSVC flags | `-Wall -Wextra -fno-rtti -fno-exceptions` |
| MSVC | The compiler must be clang-cl. Static runtime (`MultiThreaded`), `/W4 /GR- /EHs-c-`, `/STACK:10000000` |
| Libraries | `clang-cpp` and `LLVM` shared libraries when both targets exist, otherwise the component libraries from `clangTooling` to `clangBasic` |
| Apple Clang with component libraries | The linker gets `-lto_library` with the LLVM's own `libLTO.dylib` when it exists: the official macOS archives ship the component libraries as bitcode |
| MSVC, DIA SDK | An entry of `LLVMDebugInfoPDB`'s link interface that names a missing `diaguids.lib` is pointed at the same architecture's library under `VSINSTALLDIR`. Without `VSINSTALLDIR`, or without the library there, configuring stops with a message that says what is missing |

The comments in `CMakeLists.txt` give the reasons for the MSVC settings: the
official Windows libraries are built by clang-cl and a cl-built tool crashes
on the first standard library header. The stack size is the one `clang.exe`
gets.

The builds used for these documents were Release:

| Host | LLVM | Libraries | Executable |
|---|---|---|---|
| macOS ARM64 | 21.1.8 from Homebrew, `CMAKE_PREFIX_PATH=/opt/homebrew/opt/llvm` | `libclang-cpp.dylib` and `libLLVM.dylib`, dynamic | Needs that LLVM at run time |
| macOS ARM64 | 22.1.8, official archive | Static component libraries | About 40 MB. Needs only the builtin headers from the archive at run time |
| Linux ARM64 (Ubuntu 25.10) | 22.1.8, official archive | Static component libraries | 60 MB, 46 MB stripped. Needs `libz.so.1`, the C++ runtime and glibc |
| Windows 11 ARM64 | 22.1.8, official package | Static component libraries, static runtime | 30 MB. Needs only system DLLs |

All four build with no warning under `AUTOCXX_CLANG_WERROR=ON`.

### macOS ARM64

With Homebrew the LLVM prefix is `/opt/homebrew/opt/llvm`. It has the two
shared libraries, so the extractor links them.

The official release archive is unpacked and its folder given as the
prefix:

```sh
mkdir -p ~/opt/llvm-22
tar -xJf LLVM-22.1.8-macOS-ARM64.tar.xz -C ~/opt/llvm-22 --strip-components=1
cmake -S clang/extractor -B <build dir> -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_PREFIX_PATH=$HOME/opt/llvm-22
cmake --build <build dir> --parallel 4
export AUTOCXX_CLANG_PATH=<build dir>/autocxx-clang
```

- The archive has no `libLLVM.dylib`, so the extractor links the static
  component libraries. The tool is self-contained.
- These libraries are LLVM bitcode. Xcode's linker cannot read them on its
  own. When the compiler is Apple Clang, the build passes
  `-lto_library <prefix>/lib/libLTO.dylib` to the linker. The link takes
  about a minute and 2 GB of memory.
- The linker prints `ignoring duplicate libraries` for several `clang`
  component libraries. It is a linker note, not a compiler warning, so
  `AUTOCXX_CLANG_WERROR=ON` still builds.
- System headers come from the SDK, as for any Clang outside Xcode. See
  [Running by hand](#running-by-hand).

### Linux ARM64

Measured on Ubuntu 25.10, aarch64, glibc 2.42, with GCC 15.2, CMake 3.31.6
and Ninja 1.12.1. No source change was needed.

```sh
tar -xf LLVM-22.1.8-Linux-ARM64.tar.xz
cmake -S clang/extractor -B <build dir> -G Ninja -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_PREFIX_PATH=<unpacked archive>
cmake --build <build dir> --parallel 4
export AUTOCXX_CLANG_PATH=<build dir>/autocxx-clang
```

- The LLVM 22 archive's static libraries are ordinary ELF objects. GNU ld
  links them. No LTO linker is needed. The LLVM 21 archive for the same host
  held LLVM bitcode instead.
- The archive is 1.77 GB and unpacks to 11.8 GB. Unpack all of it, or at
  least `include`, `lib/cmake`, `lib/clang`, `lib/*.a` and every program and
  shared library the CMake package names (7.6 GB). CMake checks each file of
  LLVM's exported targets. With only the libraries it stops with "The
  imported target "llvm-tblgen" references the file … but this file does
  not exist".
- LLVM's CMake package looks for zlib, zstd and libxml2. With their
  development packages (`zlib1g-dev`, `libzstd-dev`, `libxml2-dev`)
  installed the build passes. A build without them was not tried.
- The archive has `libclang-cpp.so` but no `libLLVM.so`, so the component
  libraries are linked statically.
- The build takes about 22 s on 4 jobs and 1.1 GiB of memory.
- The program's highest symbol versions are `GLIBC_2.34` and
  `GLIBCXX_3.4.30` (GCC 12 or newer). It needs the host's libstdc++.

### Windows ARM64

You need:

- Visual Studio 2022 or newer (Build Tools are enough) with the ARM64 C++
  tools. They bring CMake and Ninja.
- clang-cl from the same LLVM release as the libraries. The official
  libraries are built by clang-cl. A cl-built extractor crashes on the first
  standard library header.
- The LLVM development package
  `clang+llvm-22.1.8-aarch64-pc-windows-msvc.tar.xz` from the LLVM release
  page. The installer has no C++ libraries or CMake packages.

In a developer command prompt for ARM64 (`vcvarsall.bat arm64`):

```bat
set LLVM=<unpacked package>
cmake -S clang\extractor -B <build dir> -G Ninja -DCMAKE_BUILD_TYPE=Release ^
      -DCMAKE_C_COMPILER=clang-cl -DCMAKE_CXX_COMPILER=clang-cl ^
      -DCMAKE_PREFIX_PATH=%LLVM%
cmake --build <build dir> --parallel 4
set AUTOCXX_CLANG_PATH=<build dir>\autocxx-clang.exe
```

- Give clang-cl by a path without spaces, or by its 8.3 short name. A quoted
  path with a space can be split by `cmd`.
- The package names the DIA SDK at the path of the machine that built it.
  The build uses the DIA SDK of your Visual Studio instead. This needs
  `VSINSTALLDIR`, which the developer prompt sets.
- The package's CMake files name every program in `bin`. Only the libraries,
  the headers and `lib\clang\22` are used. The full package unpacks to
  3.8 GB, the libraries and headers alone to 0.6 GB. To save the difference,
  unpack only `include` and `lib` and create an empty file for each `bin`
  program the CMake files name.
- `Could NOT find LibXml2`, or a LibXml2 found elsewhere on `PATH`, does not
  matter. The extractor does not link it.
- The executable has a 10 MB stack reserve. It needs only `KERNEL32`,
  `ntdll`, `ADVAPI32`, `VERSION`, `OLEAUT32`, `ole32` and `SHELL32`.

### Builtin headers in captured arguments

The extractor takes its own builtin headers from the resource directory. The
captured arguments can name another Clang's headers ahead of them.

The engine passes bindgen the `-isystem` directories of a `clang` program.
It looks at `CLANG_PATH`, the directory of the loaded libclang,
`llvm-config --bindir` and `PATH`, in that order. The official archives keep
libclang in `lib` and `clang` in `bin`, so the second finds nothing. The
extractor receives the same arguments. So both sides parse with the builtin
headers of the first `clang` found. In the runs of
[results.md](results.md) that was Xcode's Clang 17 on macOS and a
distribution Clang 20 on Linux ARM64.

For the integration fixtures this changes no fact: a Linux capture with
`CLANG_PATH` set to the archive's `bin/clang` gave the same findings. Headers
with intrinsics, such as `<arm_neon.h>`, fail with builtin headers of
another Clang version. Set `CLANG_PATH` to the `clang` of the same LLVM.

## Running by hand

Version and protocol:

```sh
autocxx-clang version
```

A request from a file:

```sh
autocxx-clang < request.json > response.json; echo "exit $?"
```

A quick request from the shell. Use `printf '%s'`: in zsh `echo` turns `\n`
in the JSON into a control character and the request is refused as
malformed JSON.

```sh
printf '%s' '{"protocol":1,"working_dir":"'"$PWD"'","input":{"name":"a.h","contents":"struct S { int x; };\n"},"select":["S"]}' \
  | autocxx-clang | python3 -m json.tool
```

The command line form, with timing on stderr:

```sh
autocxx-clang extract --input header.hpp --select ns::A --dependencies include_edges --timing -- -std=c++17 -Iinclude
```

On macOS a Clang outside Xcode needs the SDK for system headers:
`-isysroot "$(xcrun --show-sdk-path)"`. The acceptance tests add this
themselves.

A crash prints LLVM's stack dump on stderr. With a Release build the dump has
function names from the export table but no line numbers. To find the
smallest selection that still crashes, remove names from `select` and run
again. Each run of a fixture-sized request took well under a second here.

The Rust side can print any graph as text:

```rust
let unit = clang.extract(&request)?;
print!("{}", unit.dump());
```
