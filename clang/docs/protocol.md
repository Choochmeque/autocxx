# The extractor protocol

The extractor reads one JSON request on stdin and writes one JSON response on
stdout. The protocol number is 1. Both sides read strictly: an unknown key is
an error on either side. This page lists every request key, the response
layout, the exit codes and the streams, with one real request and response.

## Contents

- [Streams and exit codes](#streams-and-exit-codes)
- [Request](#request)
- [How names are normalised](#how-names-are-normalised)
- [Response](#response)
- [Error codes](#error-codes)
- [Protocol number checks](#protocol-number-checks)
- [Timing](#timing)
- [Command line](#command-line)
- [Limits](#limits)
- [A complete exchange](#a-complete-exchange)
- [Real refusals](#real-refusals)

## Streams and exit codes

| Stream | Contents |
|---|---|
| stdin | One JSON request. Read to the end before anything is parsed |
| stdout | One JSON response on one line, followed by a newline. Object keys are printed sorted |
| stderr | The timing line when the request asked for timing. Clang's count line, such as `1 error generated.`, when the parse had errors. LLVM's stack dump when the process crashes. The client never parses stderr except for the timing line |

| Exit code | Meaning | Response `status` |
|---|---|---|
| 0 | Answered | `ok` or `partial` |
| 2 | Refused | `error` |
| Any other code, or a signal | The extractor failed. There may be no response | None |

Constants for 0 and 2 are `EXIT_ANSWERED` and `EXIT_REFUSED` in
[`clang/src/request.rs`](../src/request.rs). The client requires the exit
code and the status to agree. See [client.md](client.md#decoding-and-validation).

## Request

The request is one JSON object. The C++ reader is
[`clang/extractor/src/request.cpp`](../extractor/src/request.cpp). The Rust
writer is `wire::Request` in [`clang/src/wire.rs`](../src/wire.rs).

| Key | JSON type | Default | Meaning | Validation message on a bad value |
|---|---|---|---|---|
| `protocol` | integer | Required | Protocol the request speaks | `missing 'protocol'`, `'protocol' must be an integer in the signed 64-bit range` |
| `working_dir` | string | The extractor's current directory | Directory relative paths resolve against. Must exist | `'working_dir' must be a string`. A directory that cannot be used: `the working directory <dir> cannot be used` |
| `input` | object | Required | The header. Either `{"path": P}` alone or `{"name": N, "contents": C}` exactly | `missing object 'input'`, `'input' needs 'path' alone, or 'name' and 'contents'`, `'input' needs exactly 'name' and 'contents'` |
| `files` | array of `{"name","contents"}` | `[]` | Further in-memory files. Sorted by name after reading | `'files' must be an array`, `every entry of 'files' needs exactly 'name' and 'contents'` |
| `args` | array of strings | `[]` | Clang arguments, in order | `'args' must be an array of strings` |
| `select` | array of strings | `[]` | Selectors | `'select' must be an array of strings`, `empty name in 'select'` |
| `instantiate` | array of strings | `[]` | Type spellings to complete | `'instantiate' must be an array of strings`, `empty name in 'instantiate'` |
| `constants` | array of strings | `[]` | Macro or variable names to evaluate | `'constants' must be an array of strings`, `empty name in 'constants'` |
| `closure` | string | `"selected"` | `"selected"` or `"reachable"` | `'closure' must be "selected" or "reachable"` |
| `dependencies` | string | `"paths"` | `"none"`, `"paths"` or `"include_edges"` | `'dependencies' must be "none", "paths" or "include_edges"` |
| `resource_dir` | string | See [extractor.md](extractor.md#resource-directory) | Clang's builtin headers | `'resource_dir' must be a string` |
| `timing` | boolean | `false` | Write the timing line on stderr | `'timing' must be a boolean` |

Order of checks:

1. The body must be JSON: `malformed JSON: <LLVM parser message>`.
2. It must be an object: `the request is not a JSON object`.
3. Unknown keys are rejected before anything else. The first unknown key in
   byte order is named: `unknown request key '<key>'`.
4. The keys are read in the order of the table above.
5. Names are normalised and grouped. An empty name is rejected.
6. The protocol number is compared. See
   [Protocol number checks](#protocol-number-checks).
7. The working directory, the input file and the in-memory files are set up.

All validation failures are `bad_request` refusals, except a missing input
file, which is `input_not_found` with the absolute path as message.

The Rust `Request` builder writes every key except `working_dir` and
`resource_dir` when they are not set. It always writes `closure`,
`dependencies` and `timing`.

Paths:

- A relative `input.path`, `input.name` or `files[].name` is made absolute
  against `working_dir`. `.` and `..` are removed.
- In-memory files live in an in-memory file system layered over the real
  one. A relative `#include` from the in-memory header resolves next to its
  absolute name.
- The extractor writes its own main file, `<working_dir>/__autocxx_request__.cpp`,
  in memory. See [extractor.md](extractor.md#the-synthetic-main-file).

A selector containing `<` is also added to the instantiation list. It is
answered by that instantiation.

## How names are normalised

Selectors, instantiations and constants are normalised before lookup:

1. Whitespace is removed, except one space where it separated two identifier
   characters (`[A-Za-z0-9_]`).
2. A leading `::` is removed.
3. Spellings that normalise to the same name are one request item. All
   spellings are kept, sorted, in the item's `spellings`.
4. Items are processed in byte order of the normalised name.

Measured examples: `" S"`, `"::S"` and `"S"` became one selector `S` with
three spellings. `"Arr<char, 2>"` became `Arr<char,2>`. `"  "` was refused
with `empty name in 'select'`.

## Response

Every response carries every key, so the client can read it strictly. A
refusal carries the same keys with empty values.

| Key | Type | In a refusal | Contents |
|---|---|---|---|
| `protocol` | integer | 1 | Protocol of the response |
| `tool` | object | Yes, `resource_dir` empty | `version`, `llvm_version`, `clang_version`, `resource_dir` |
| `status` | string | `"error"` | `ok`, `partial` or `error` |
| `errors` | array | One entry | `{"code","message"}`. Empty for `ok`, one `clang_errors` entry for `partial` |
| `target` | object or null | `null` | [Target](ir1.md#tool-target-and-status) |
| `files` | object | Filled when the parse ran | `{"prefixes":[…],"entries":[…]}` |
| `dependencies` | object or null | Filled when the parse ran | `null` for mode `none`. See [Files and dependencies](ir1.md#files-and-dependencies) |
| `selectors` | array | `[]` | [Selector results](ir1.md#selectors-instantiations-constants-and-macros) |
| `instantiations` | array | `[]` | |
| `constants` | array | `[]` | |
| `macros` | array | `[]` | |
| `decls` | array | `[]` | [Declarations](ir1.md#declarations) |
| `types` | array | `[]` | [Types](ir1.md#types) |
| `overload_sets` | array | `[]` | |
| `invalid_decls` | array of ids | `[]` | |
| `diagnostics` | array | Filled when the parse ran | Every diagnostic, refusals included |
| `sema` | object | All zero | `forced_implicit_members`, `resolved_exception_specs`, `completed_specializations`, `passes` |

The graph keys (`target` to `invalid_decls` and `sema`) are filled only when
the status is not `error`. In a `driver_error` or `fatal_error` refusal the
`files`, `dependencies` and `diagnostics` keys are filled, so the client can
print the errors with their paths.

Field names and value spellings of every object are listed in
[ir1.md](ir1.md). The names that differ from the Rust model are given there
per type.

## Error codes

`errors[0].code` names why a response is not a plain `ok`:

| Code | Status | Exit | When | Rust result |
|---|---|---|---|---|
| `bad_request` | `error` | 2 | The request is malformed, an option is unknown or the working directory cannot be used | `Error::Refused { refusal: Refusal::BadRequest, .. }` |
| `protocol_mismatch` | `error` | 2 | The request's protocol is not 1 | `Error::Refused { refusal: Refusal::ProtocolMismatch, .. }` |
| `input_not_found` | `error` | 2 | The input path does not exist | `Error::Refused { refusal: Refusal::InputNotFound, .. }` |
| `driver_error` | `error` | 2 | An error diagnostic in the driver phase | `Error::Driver(lines)` |
| `fatal_error` | `error` | 2 | Any fatal diagnostic, from the parse or from Sema work | `Error::Fatal(lines)` |
| `unstable_state` | `error` | 2 | 16 passes without a settled state | `Error::Refused { refusal: Refusal::UnstableState, .. }` |
| `no_ast` | `error` | 2 | The parse produced no AST and no driver or fatal error explains it | `Error::Refused { refusal: Refusal::NoAst, .. }` |
| `clang_errors` | `partial` | 0 | At least one error not attributed to a request item. Message: `<N> error(s)` | `Error::Partial(unit)` unless the request allows partial results |

When several apply, the first in this order wins: `driver_error`,
`fatal_error`, `unstable_state`, `no_ast`, `clang_errors`.

`no_ast` and `unstable_state` were not produced in the checks run for these
documents. `fatal_error` from Sema work was produced; see
[results.md](results.md#extractor-defect-a-fatal-error-during-extraction).

## Protocol number checks

| Where | Check | Result |
|---|---|---|
| Extractor, request | `protocol` must be an integer in the signed 64-bit range | `bad_request` otherwise |
| Extractor, request | The value must equal 1. It is compared at full width, so `4294967297` does not wrap onto 1 | `protocol_mismatch`: `the request speaks protocol <N>, this tool 1` |
| Client, response | A lenient probe reads only `protocol` before the strict parse | `Error::ProtocolMismatch { expected: 1, found }` |
| Client, `version` | The same probe on the output of `autocxx-clang version` | `Error::ProtocolMismatch` |

The extractor checks unknown keys before the protocol number. A request of a
future protocol that adds a key is therefore refused as `bad_request`
(`unknown request key …`) and not as `protocol_mismatch`. This was observed:
`{"protocol":2,"zeta":1,…}` gave `unknown request key 'zeta'`.

## Timing

With `"timing": true` the extractor writes one line to stderr after the
response:

```text
autocxx-clang-timing {"extract":9771,"parse":40530,"serialize":247,"total":52850}
```

This line is real output of the `extract` command on
`clang/tests/fixtures/deps/top.hpp`. All values are microseconds.

| Key | Measured from | To |
|---|---|---|
| `parse` | Start of the run | The AST consumer is called |
| `extract` | Start of extraction | End of all passes |
| `serialize` | End of the Clang invocation | Response written |
| `total` | Start of the run | Response written |

Timing is the only non-deterministic output, which is why it is not in the
response. The client looks for the prefix `autocxx-clang-timing ` and fails
with `MalformedResponse` when timing was requested and the line is missing.

## Command line

```text
usage:
  autocxx-clang                 read a JSON request on stdin
  autocxx-clang version         print the protocol and versions
  autocxx-clang extract --input FILE [--select NAME]... [--instantiate TYPE]...
                [--constant NAME]... [--closure selected|reachable]
                [--dependencies none|paths|include_edges] [--timing]
                [-- CLANG_ARGS...]
```

This is the extractor's own usage text.

- With no argument the extractor reads a request on stdin.
- `version` with no further argument prints
  `{"protocol":1,"tool":{…}}` and exits 0.
- `extract` builds the same request from options. It always uses protocol 1
  and an on-disk input. Arguments after `--` are Clang arguments.
- An unknown command or option, or a missing `--input`, is a `bad_request`
  refusal with the usage text in the message.

Real output of `autocxx-clang version` with an extractor built against the
official LLVM 22.1.8 archive for macOS. The resource directory is shortened:

```json
{"protocol":1,"tool":{"clang_version":"clang version 22.1.8 (https://github.com/llvm/llvm-project ca7933e47d3a3451d81e72ac174dcb5aa28b59d1)","llvm_version":"22.1.8","resource_dir":"/…/llvm-22/lib/clang/22","version":"0.33.0"}}
```

## Limits

| Limit | Value | Where |
|---|---|---|
| Request size | No limit is set. stdin is read whole into memory | `main.cpp` |
| Response size | No limit is set. The client collects stdout whole | `process.rs` |
| Passes | 16, then `unstable_state` | `kMaxPasses` in `extract.cpp` |
| Inclusion reasons per declaration | 4, the rest counted in `more_reasons` | `need()` in `extract.cpp` |
| Deadline | 120 s by default, over the whole exchange | `Clang::DEFAULT_TIMEOUT` |
| Integers | `protocol` as signed 64-bit. Template integral values as `i128` in Rust | `request.cpp`, `convert.rs` |
| Paths | UTF-8 only. A non-UTF-8 path fails in the client with `InvalidRequest` | `path_str` in `request.rs` |
| Clang's error limit | Clang's default. After it Clang emits the fatal `too many errors emitted, stopping now` | Not set by the extractor |

## A complete exchange

The following request and response are real. The request was sent with
`printf '%s' … | autocxx-clang`. The response is the extractor's single
output line, pretty-printed with `python3 -m json.tool` for reading. Key order
is the extractor's own.

Request:

```json
{"protocol":1,"working_dir":"/private/tmp/…/doc-probe","input":{"name":"small.h","contents":"enum class E : short { A, B = 4 };\nint f(E e, int n = 1);\n"},"args":["--target=x86_64-unknown-linux-gnu"],"select":["f"],"dependencies":"paths"}
```

The working directory is shortened here. It was an existing scratch
directory. The resource directory in the response is shortened too.

Exit code: 0. stderr: empty. Response:

```json
{
    "constants": [],
    "decls": [
        {
            "access": "none",
            "attrs": [],
            "comment": null,
            "display_name": "f",
            "entity": {
                "consteval": false,
                "constexpr": false,
                "defaulted": false,
                "deleted": false,
                "exception": {
                    "noexcept": false,
                    "resolved_by_sema": false,
                    "spec": "none",
                    "state": "evaluated"
                },
                "explicitly_defaulted": false,
                "inline": false,
                "kind": "function",
                "method": null,
                "overload_set": 0,
                "params": [
                    {
                        "has_default": false,
                        "invalid": false,
                        "name": "e",
                        "spelling": "E",
                        "type": 1
                    },
                    {
                        "has_default": true,
                        "invalid": false,
                        "name": "n",
                        "spelling": "int",
                        "type": 0
                    }
                ],
                "return": {
                    "invalid": false,
                    "spelling": "int",
                    "type": 0
                },
                "role": "free",
                "template_args": null,
                "template_defaults": 0,
                "template_pattern": false,
                "variadic": false
            },
            "id": 0,
            "implicit": false,
            "included_because": [
                {
                    "from": null,
                    "reason": "selected"
                }
            ],
            "invalid": false,
            "loc": {
                "col": 5,
                "file": 0,
                "line": 2
            },
            "more_reasons": 0,
            "name": "f",
            "parent": null,
            "qualified_name": "f",
            "usr": "c:@F@f#$@E@E#I#"
        },
        {
            "access": "none",
            "attrs": [],
            "comment": null,
            "display_name": "E",
            "entity": {
                "complete": true,
                "enumerators": [
                    {
                        "name": "A",
                        "value": "0"
                    },
                    {
                        "name": "B",
                        "value": "4"
                    }
                ],
                "kind": "enum",
                "scoped": true,
                "underlying": 2
            },
            "id": 1,
            "implicit": false,
            "included_because": [
                {
                    "from": 0,
                    "reason": "type_use"
                }
            ],
            "invalid": false,
            "loc": {
                "col": 12,
                "file": 0,
                "line": 1
            },
            "more_reasons": 0,
            "name": "E",
            "parent": null,
            "qualified_name": "E",
            "usr": "c:@E@E"
        }
    ],
    "dependencies": {
        "files": [
            0
        ],
        "mode": "paths"
    },
    "diagnostics": [],
    "errors": [],
    "files": {
        "entries": [
            {
                "origin": "in_memory",
                "path": "small.h",
                "prefix": 0,
                "system": false
            }
        ],
        "prefixes": [
            {
                "kind": "working_dir",
                "path": "/private/tmp/…/doc-probe"
            }
        ]
    },
    "instantiations": [],
    "invalid_decls": [],
    "macros": [],
    "overload_sets": [
        {
            "id": 0,
            "members": [
                0
            ],
            "name": "f",
            "scope": null
        }
    ],
    "protocol": 1,
    "selectors": [
        {
            "decls": [
                0
            ],
            "reason": null,
            "selector": "f",
            "spellings": [
                "f"
            ],
            "status": "matched",
            "via": []
        }
    ],
    "sema": {
        "completed_specializations": 0,
        "forced_implicit_members": 0,
        "passes": 1,
        "resolved_exception_specs": 0
    },
    "status": "ok",
    "target": {
        "char_signed": true,
        "cplusplus": 201703,
        "cxx_abi": "itanium",
        "long_bits": 64,
        "long_double_bits": 128,
        "msvc_version": null,
        "pointer_bits": 64,
        "triple": "x86_64-unknown-linux-gnu",
        "wchar_bits": 32
    },
    "tool": {
        "clang_version": "clang version 22.1.8 (https://github.com/llvm/llvm-project ca7933e47d3a3451d81e72ac174dcb5aa28b59d1)",
        "llvm_version": "22.1.8",
        "resource_dir": "/…/llvm-22/lib/clang/22",
        "version": "0.33.0"
    },
    "types": [
        {
            "canonical": 0,
            "cv": {
                "address_space": null,
                "const": false,
                "restrict": false,
                "volatile": false
            },
            "id": 0,
            "shape": {
                "builtin": "int",
                "kind": "builtin",
                "size_bits": 32
            },
            "spelling": "int"
        },
        {
            "canonical": 1,
            "cv": {
                "address_space": null,
                "const": false,
                "restrict": false,
                "volatile": false
            },
            "id": 1,
            "shape": {
                "aliased": null,
                "args": null,
                "decl": 1,
                "defaults": 0,
                "kind": "named"
            },
            "spelling": "E"
        },
        {
            "canonical": 2,
            "cv": {
                "address_space": null,
                "const": false,
                "restrict": false,
                "volatile": false
            },
            "id": 2,
            "shape": {
                "builtin": "short",
                "kind": "builtin",
                "size_bits": 16
            },
            "spelling": "short"
        }
    ]
}
```

What the exchange shows:

- `f` was selected. `E` came in through its parameter type with reason
  `type_use` from declaration 0.
- `f` has no exception specification. It is `evaluated` with
  `noexcept: false`: a function without a specification may throw.
- The file table holds only `small.h`. The synthetic main file got no id,
  because no location named it.
- One pass sufficed: no Sema work was needed.
- `"comment": null` and `"method": null` are explicit. No key is ever left
  out.

## Real refusals

Each line below is real output, reduced to `status` and `errors`. All exited
with code 2.

| Request | `errors` |
|---|---|
| `{"protocol":2,"input":{"path":"a.h"}}` | `protocol_mismatch`: `the request speaks protocol 2, this tool 1` |
| `{"protocol":2,"zeta":1,"input":{"path":"a.h"}}` | `bad_request`: `unknown request key 'zeta'` |
| `[1]` | `bad_request`: `the request is not a JSON object` |
| `{"protocol":1,"input":{"path":"a.h"},"timing":1}` | `bad_request`: `'timing' must be a boolean` |
| A `working_dir` that does not exist | `bad_request`: `the working directory /tmp/doc cannot be used` |
| A missing input file | `input_not_found`: the absolute path |
| An argument `-fno-such-flag` | `driver_error`: `the compiler driver rejected the arguments`. The diagnostic has phase `driver` |
| A missing `#include` | `fatal_error`: `the parse stopped at a fatal error`. The diagnostic has level `fatal` and phase `parse` |
| `autocxx-clang nonsense` | `bad_request`: `unknown command nonsense` followed by the usage text |
