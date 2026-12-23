# Comparing the two frontends

The comparison has two steps. The integration tests run in engine-only mode
and the engine writes what it read from bindgen to a records file. The
comparer `autocxx-clang-parity` sends the same input to the extractor and
gives every fact of every entity a verdict. This page describes the records,
the comparer, the output files and how to investigate one finding.

## Contents

- [Running it](#running-it)
- [Capture](#capture)
- [Engine-only mode](#engine-only-mode)
- [Record format](#record-format)
- [The comparer](#the-comparer)
- [Entities and keys](#entities-and-keys)
- [Facts](#facts)
- [Verdicts](#verdicts)
- [Absent by design](#absent-by-design)
- [Output files](#output-files)
- [A worked investigation](#a-worked-investigation)
- [Adding a fact](#adding-a-fact)

## Running it

On a few fixtures, verified for this page with the filter
`calling_convention_test`:

```sh
export AUTOCXX_CLANG_PATH=<build dir>/autocxx-clang
rm -f /path/to/records.tsv     # records are appended
AUTOCXX_TEST_ENGINE_ONLY=1 AUTOCXX_CLANG_PARITY=/path/to/records.tsv \
  cargo test -p autocxx-integration-tests --test integration_tests calling_convention_test
cargo run -p autocxx-clang-parity -- /path/to/records.tsv /path/to/out 4
```

That run took 13.7 s for the capture: 27 tests passed. It wrote 325 records
in 39 units: 39 `input`, 245 `entity`, 37 `special_members` and 4
`inherited`. The comparer printed this table to stdout and wrote it with the
other files:

```text
group	same	differs	engine_only	clang_only	absent_by_design	engine_refused	not_selected
access	150	0	0	0	0	0	0
bases	36	0	0	0	0	0	0
engine_refusals	0	0	0	0	0	2	0
exception_spec	187	0	0	0	187	0	0
fields	45	0	0	0	0	0	0
identity_and_kind	498	0	7	9	0	0	37
identity_keys	0	0	0	0	228	0	0
inherited_members	7	0	0	0	5	0	0
layout	180	0	0	0	45	0	0
method_qualifiers	1220	0	0	0	141	0	0
signature	561	0	0	0	0	0	0
special_members	388	5	1	2	55	0	0
```

Units: 38 `compared`, 1 `engine_read_nothing`.

On all fixtures, drop the filter. The full run for [results.md](results.md)
took 2,593 s for the capture. The comparer's third argument is the number of
threads, each running one extractor at a time. It defaults to 4.

## Capture

`engine/src/conversion/parity_facts.rs` is the observer. Every function in it
returns at once unless `AUTOCXX_CLANG_PARITY` names a file. The variable is
read once per process.

| Call | Where | Writes |
|---|---|---|
| `begin_unit()` | `engine/src/lib.rs`, before `builder.generate()` | Nothing. Starts a unit on this thread with id `<process id>-<counter>` |
| `observe_include(file)` | `parse_callbacks.rs`, bindgen's `include_file` callback | Nothing. Notes the file |
| `observe_input(&Input)` | `engine/src/lib.rs`, right after `generate()`, whether it succeeded or not | One `input` record |
| `observe_parsed(apis, results, bindgen_mod)` | `conversion/mod.rs`, after the parse phase | One `entity` record per API item of a recorded kind |
| `observe_special_members(class, found)` | `implicit_constructors.rs`, `ItemsFound::parity_facts` | One `special_members` record per analysed class |
| `observe_inherited(results, class, rows)` | `analysis/fun/parity_inherited.rs` | One `inherited` record per row |

The unit is thread-local. Every record written on a thread carries the unit
started last on that thread.

What the input captures:

- `header`: the full text bindgen parsed, with the engine's prelude and
  probes.
- `args`: `make_clang_args`, the arguments from the bindgen environment
  variables (`clang_target.rs`) and `-isystem` for each of
  `clang_sys`'s C++ search paths. This is what `bindgen_parse_args` returns.
- `files`: every file the parse read from inside one of the include
  directories, with its contents. A build may delete them after generation.

What it does not capture:

- A header included by an absolute path outside the include directories.
  The extractor then reports `file not found`.
- The `--target` bindgen adds on its own for a cross build. It is not part of
  `bindgen_parse_args`.

## Engine-only mode

`AUTOCXX_TEST_ENGINE_ONLY` set to any value, even empty, makes
`integration-tests/src/lib.rs` stop each fixture once the engine has
generated its code:

- `do_run_test_manual` returns `Ok(())` after `build_listing_files`.
- `build_from_folder` returns `Ok(())` at its start.

Nothing is compiled or run. A fixture that expects a later failure would
then see success. Those fixtures call `ExpectFailure::expect_failure` on the
result instead of `expect_err`:

```rust
let Some(err) = run_test(...).expect_failure("...") else { return; };
```

`expect_failure` returns the error when there is one. On success in
engine-only mode it prints `not checked in engine-only mode: <text>` and
returns `None`, so the test returns early and passes. On success otherwise it
panics with the text. There are 42 call sites in
`integration-tests/tests/`.

## Record format

One record per line:

```text
<site>\t<kind>\t<json>
```

| Field | Meaning |
|---|---|
| `site` | The Rust source location that wrote it, from `#[track_caller]`, such as `engine/src/conversion/parity_facts.rs:176:9` |
| `kind` | `input`, `entity`, `special_members` or `inherited` |
| `json` | One JSON object. A raw newline in it is written as `\n`. It always has `unit` |

Lines are written by `clang_type_text::record`, the engine's existing record
writer. It opens the file in append mode and writes each line with one
`write_all`. A write failure panics with the variable name and the path.

### `input`

| Key | Type | Meaning |
|---|---|---|
| `unit` | string | Unit id |
| `header_name` | string | The name bindgen parsed the header under |
| `header` | string | The header text bindgen parsed |
| `args` | strings | The Clang arguments bindgen used |
| `select` | strings | The names the directives must generate |
| `blocked` | strings | What `block!` keeps out |
| `generate_all` | bool | No directive narrowed the allowlist |
| `files` | `[{name, contents}]` | Files read from the include directories |

### `entity`

Every entity has `unit`, `kind`, `cpp` (C++ qualified name) and `rust` (the
engine's name). By kind:

| `kind` | Further keys |
|---|---|
| `function` | `class` (scope of a method or static method, else null), `params` (type trees), `ret` (type tree), `variadic`, `const`, `volatile`, `ref_qualifier`, `access`, `virtualness`, `special`, `method_kind`, `deleted_or_defaulted`, `exception`, `calling_convention`, `is_final`, `consteval`, `defaulted_parameters` |
| `record` | `class_key`, `size`, `align`, `abstract`, `final`, `fields` (`[{name, rust, type, public}]`), `bases` (`{named: [{cpp, public, virtual}], instantiations: [{spelling, public, virtual}], count}` or null) |
| `enum` | `underlying`, `scoped`, `enumerators` (`[{name, value}]`) |
| `typedef`, `forward`, `opaque`, `constant`, `variable` | None |
| `concrete` | `spelling`: the C++ definition of the concrete type |
| `ignored` | `why`: the engine's refusal text |

Values that are Rust enums in the engine are written with their `Debug` form,
for example `"Struct"`, `"LValue"`, `"Defaulted"`.

Type trees:

| Key | Meaning |
|---|---|
| `ptr` | Pointer to the tree |
| `lref`, `rref` | References |
| `array` with `len` | Array, length as tokens |
| `fn` with `params`, `ret`, `variadic` | Function type |
| `named` with optional `args` | A type of the bindgen module, by C++ name |
| `builtin` | A Rust primitive or other path, by its last segment |
| `text` | Anything else, as tokens |
| `const`, `volatile` | Flags on the tree |

bindgen marker types are translated: reference markers become `lref` and
`rref`, `Const` and `Volatile` become flags, `Opaque`, `CppName`, `StdArray`
and `Option` are unwrapped, `LongDouble`, `Float128` and `NullPtr` become
builtins. `DataMemberPointer` stays as `text`. A marker the observer does not
know, such as `__bindgen_marker_HiddenClassArgument`, ends up as a `builtin`
of that name.

### `special_members`

`unit`, `cpp` and the analysis result of `ItemsFound::parity_facts`:

| Key | Values |
|---|---|
| `default_constructor`, `destructor`, `const_copy_constructor`, `non_const_copy_constructor`, `move_constructor`, `const_move_constructor` | `not_present`, `implicit` or the access as `Public`, `Protected`, `Private` |
| `destructor_is_trivial` | bool |

### `inherited`

`unit`, `cpp` (the class), `name` (the member), `state` (`visible`,
`hidden`, `ambiguous` or `unknown`), `from` (the class lookup found it in),
`path` (`direct`, `indirect` or `using`) and `access` (for a
using-declaration).

The engine writes these from its own member lookup. For a class with a base
bindgen could not name it writes one row with `name` `*` and `state`
`unknown`. A name found in the class itself is `hidden`.

## The comparer

[`tools/clang-parity/`](../../tools/clang-parity/):

| File | Contents |
|---|---|
| [`src/main.rs`](../../tools/clang-parity/src/main.rs) | `autocxx-clang-parity <records> <out dir> [jobs]`. Splits the units into `jobs` chunks, one thread each. Writes the output files |
| [`src/records.rs`](../../tools/clang-parity/src/records.rs) | Reads the records file and groups lines by `unit`, in first-seen order. An unknown kind or a line without three fields is an error |
| [`src/lib.rs`](../../tools/clang-parity/src/lib.rs) | `selection`, `request`, `run`, `compare_unit` |
| [`src/facts.rs`](../../tools/clang-parity/src/facts.rs) | Both sides brought to entities and facts in one form |
| [`src/ty.rs`](../../tools/clang-parity/src/ty.rs) | The comparison form of types |
| [`src/compare.rs`](../../tools/clang-parity/src/compare.rs) | Verdicts, groups, the tally |

`run` for one unit:

1. No `input` record: `failed: no input record`.
2. No `entity` and no `special_members` records: `engine_read_nothing`.
3. The selection is computed. Empty: `nothing_selected`.
   - Without `generate_all`: the input's `select`, plus the `cpp` name of
     every free function entity whose last component starts with `operator`.
     The engine binds those as methods of the selected classes and no
     directive names them.
   - With `generate_all`: the `cpp` name of every `record`, `enum`,
     `typedef` and `function` entity, scaffolding left out.
4. The request: the input's header as an in-memory file under
   `header_name`, its `args`, its `files`, the selection, `closure:
   selected`, `dependencies: none`, `allow_partial` and `allow_unmatched`.
   The working directory is the comparer's own.
5. `extract`. `Ok`, `Partial` and `UnmatchedSelectors` are compared.
   `Refused(UnstableState)` is `unstable_state`. Any other error is
   `failed: <message>`.
6. `compare_unit`: both sides to facts, each name in `blocked` added as an
   engine entity `ignored <name>` with `ignored.why` = `block!`, then the
   tally.

Scaffolding, skipped on both sides: names starting with `__autocxx`,
containing `::__autocxx`, starting with `autocxx_` or starting with `rust::`.

## Entities and keys

Both sides are turned into a map from entity key to facts. The keys:

| Key | Entity |
|---|---|
| `record <name>` | A class, struct or union. A class template is a `record` with only `kind` |
| `enum <name>` | An enum |
| `typedef <name>` | A typedef or alias |
| `fn <name>(<params>)<quals>` | A function. Parameters in the comparison form of types, unqualified. Qualifiers ` const`, ` volatile`, ` &`, ` &&` |
| `special <class>` | The special member slots of a class |
| `inherited <class>::<member>` | One name a class has through its bases |
| `ignored <name>` | An entity the engine refused, or a `block!` name |

Names are brought to one form by `Context::name`:

- A leading `::` is removed.
- Inline namespaces and `(anonymous namespace)` are removed.
- Template arguments of enclosing scopes are removed: `ByEnum<int>::Node`
  becomes `ByEnum::Node`. bindgen names a member of a specialization as one
  of the template.
- On the engine side a constructor or destructor gets its C++ name. Rust
  keyword escapes such as `type_` are undone for enumerators.

Types are brought to the comparison form `Ty` of
[`ty.rs`](../../tools/clang-parity/src/ty.rs):

| Form | Example |
|---|---|
| Builtin | `void`, `bool`, `char`, `i32`, `u64`, `f32`, `f64`, `wchar`, `char16`, `long_double`, `nullptr` |
| Named | `ns::A`, `std::vector<i32>` |
| Pointer | `*(T)` |
| References | `&(T)`, `&&(T)` |
| Array | `[T; N]`, `[T]` |
| Function | `fn(A, B) -> R`, `fn(A, ...) -> R` |
| Opaque | `?<text>`: what neither side models, as that side wrote it |
| Qualifiers | `const T`, `volatile T` |

On the extractor side a type is its canonical row. Integer widths come from
the target: `int` with 32 bits is `i32`. Trailing template arguments equal to
their defaults are dropped, so both sides use the shortest spelling.
`std::array<T, N>` becomes `[T; N]`.

On the engine side a type tree is read with the target's widths. A named type
that is an alias the extractor knows is replaced by its target. A
specialization written in full is replaced by its shortest form when the
extractor holds that specialization.

A function pair whose exact keys differ is paired by the looser key
`fn <name>/<parameter count>` when each side has exactly one entity with that
loose key. The pair counts as `identity.signature_key` `differs` and its
facts are then compared.

## Facts

Every fact has a group, the row of `summary.tsv` it is counted under.

| Group | Facts |
|---|---|
| `identity_and_kind` | `entity`, `kind` |
| `identity_keys` | `identity.usr`, `identity.signature_key` |
| `signature` | `function.return`, `function.params`, `function.variadic` |
| `method_qualifiers` | `function.deleted`, `function.defaulted`, `method.*` |
| `access` | `access`, `record.field_access.*` |
| `special_members` | `special.*` |
| `exception_spec` | `exception.kind`, `exception.noexcept` |
| `bases` | `record.bases` |
| `fields` | `record.fields`, `record.field_type.*` |
| `layout` | `record.class_key`, `record.size`, `record.align`, `record.data_size`, `record.abstract`, `record.final`, `record.bitfield.*`, `record.field_offset.*` |
| `enum` | `enum.scoped`, `enum.underlying`, `enum.enumerators` |
| `engine_refusals` | `ignored` |
| `inherited_members` | `inherited.*` |
| `other` | Anything else. No fact falls here today |

Each fact, with its source on each side:

| Fact | Extractor side | Engine side |
|---|---|---|
| `kind` | The entity kind | The record kind |
| `identity.usr` | `Decl::usr` | Not recorded |
| `record.class_key` | `Record::tag` | `class_key`, lower case |
| `record.size`, `record.align` | `Record::layout` | `size`, `align` |
| `record.data_size` | `Layout::data_size` | Not recorded |
| `record.abstract` | `RecordTraits::is_abstract` | `abstract` |
| `record.final` | `RecordTraits::is_final` | `final` |
| `record.fields` | Names of the non-bitfield fields, space-separated | Names of `fields`, bindgen's own fields (`_base*`, `__bindgen*`, `_bindgen*`, `vtable_`, `_address`, `_bitfield*`) left out |
| `record.field_type.<f>` | The field's canonical type | The field's type tree |
| `record.field_access.<f>` | `true` when the field is public | `public` |
| `record.field_offset.<f>` | `Field::offset_bits` | Not recorded |
| `record.bitfield.<f>` | `Field::bit_width` | Not recorded |
| `record.bases` | Each base `T:public\|nonpublic:virtual\|direct`, sorted | The same from `named` and `instantiations`, sorted, then ` (+N not named)` when `count` is larger |
| `enum.scoped` | `Enum::scoped` | `scoped` |
| `enum.underlying` | The underlying type in the comparison form | `underlying`, from the `Debug` form such as `Integer(U32)` |
| `enum.enumerators` | `name=value` for each, space-separated | The same, values parsed from tokens |
| `function.return` | The canonical return type, unqualified. `void` for constructors and destructors | `ret`, unqualified |
| `function.params` | Canonical parameter types, unqualified | `params` |
| `function.variadic` | `Function::variadic` | `variadic` |
| `function.deleted` | `Function::deleted` | `deleted_or_defaulted` is `Deleted` |
| `function.defaulted` | `Function::explicitly_defaulted` | `deleted_or_defaulted` is `Defaulted` |
| `access` | `Decl::access` of a member | `access` of a method |
| `exception.kind` | The specification kind. From C++17, `noexcept(true)` counts as `noexcept` and `noexcept(false)` as `none` | `exception`, libclang's names translated |
| `exception.noexcept` | `ExceptionSpec::noexcept` | Not recorded |
| `method.const`, `method.volatile`, `method.ref_qualifier` | `Method` | `const`, `volatile`, `ref_qualifier` |
| `method.static` | `Method::is_static` | `method_kind` is `Static` |
| `method.virtual` | `Method::is_virtual` | `virtualness` is set |
| `method.pure` | `Method::pure` | `virtualness` is `PureVirtual` |
| `method.explicit` | `Method::explicit` | Not recorded |
| `special.kind` | `Method::special` | `special`, bindgen's names translated |
| `special.default_constructor`, `special.destructor` | The slot: `not_present` when deleted or absent, `implicit` when implicit, else the access | The `special_members` record |
| `special.const_copy_constructor`, `special.non_const_copy_constructor` | Copy constructors by whether the source is `const` | The same |
| `special.move_constructor`, `special.const_move_constructor` | Move constructors by whether the source is `const` | The same |
| `special.volatile_copy_constructor`, `special.volatile_move_constructor` | Copy and move constructors from a `volatile` source | Not recorded |
| `special.assignment.copy_assignment`, `special.assignment.move_assignment` | Assignment operators | Not recorded as a slot |
| `special.destructor_trivial` | `Method::trivial` of the destructor | `destructor_is_trivial` |
| `special.undeclared` | `true` when Clang declared no implicit members for the class | Not recorded |
| `inherited.state` | `visible` if any candidate is visible, else `ambiguous` if any is, else `hidden` | `state` |
| `inherited.from` | Declaring classes of the visible candidates, sorted | `from` |
| `inherited.path` | `using`, `direct` or `indirect` | `path` |
| `inherited.access` | The access of a using-declaration | `access`, lower case |
| `ignored` | | The engine refused the entity |

Left out on the extractor side: invalid declarations, scaffolding, class
template specializations as records, implicit records, function template
patterns and specializations, implicit functions (they still fill their
class's slots) and copy and move assignment operators as functions.
Constructors, destructors and assignment operators are left out of
`inherited`.

The comparer skips the engine kinds `forward`, `opaque`, `concrete`,
`constant` and `variable`.

## Verdicts

For two entities with the same key, each fact on either side gets one
verdict, in this order of rules:

1. Both values equal: `same`.
2. Only the engine has a `special.*` fact and the extractor's class is
   `special.undeclared = true`: `absent_by_design`.
3. Either value is an absent value for its side: `absent_by_design`.
4. Both present and different: `differs`.
5. Only the extractor has it and the fact is absent by design on the engine
   side: `absent_by_design`. The same the other way round.
6. Only the engine has it: `engine_only`. Only the extractor: `clang_only`.

A matched entity also counts one `entity` `same`.

For an entity only one side has:

| Case | Fact | Verdict |
|---|---|---|
| Engine entity of kind `ignored` | `ignored` | `engine_refused` |
| Engine row `inherited <class>::*` with state `unknown` | | Not counted |
| Engine entity out of scope | `entity`, `special.entity` or `inherited.entity` | `not_selected` |
| Other engine entity | The same | `engine_only` |
| Extractor `inherited` entity of a class the engine wrote `*` for | `inherited.entity` | `absent_by_design` |
| Extractor entity whose name the engine refused | `ignored` | `engine_refused` |
| Extractor entity out of scope | `entity`, `special.entity` or `inherited.entity` | `not_selected` |
| Other extractor entity | The same | `clang_only` |

Out of scope, on the extractor side: the declaration is in a system header
and was not selected. On the engine side: the name's top namespace is `std`,
starts with `__` or starts with `_` and a capital letter, or a prefix of the
name is a namespace, record, class template or alias of a system header that
nothing selected.

| Verdict | Meaning |
|---|---|
| `same` | Both sides report the fact with the same value |
| `differs` | Both sides report it with different values |
| `engine_only` | Only the engine reports it |
| `clang_only` | Only the extractor reports it |
| `absent_by_design` | One side cannot have this fact. Not a failure |
| `engine_refused` | The engine refused the entity, or `block!` kept it out |
| `not_selected` | One side holds the entity from outside the selection: a system header nothing selected |

## Absent by design

The list is in `facts.rs` and is printed at the end of `summary.tsv`.

Facts the engine does not have:

| Fact | Reason, as the comparer gives it |
|---|---|
| `record.field_offset` | bindgen is run with layout tests off and the engine keeps no field offsets |
| `exception.noexcept` | the engine keeps the exception specification as written; the resolved answer exists only for function types inside signatures |
| `identity.usr` | the engine has a USR only for class template members |
| `method.explicit` | the engine's function facts do not carry `explicit` |
| `special.assignment` | the engine keeps `operator=` with its class, not as a function |
| `special.trivial` | the engine has triviality only for the destructor, from its own analysis |
| `record.data_size` | bindgen reports size and alignment only |
| `record.bitfield` | bindgen packs bitfields into storage units and the engine keeps the units |
| `inherited.entity` | for a class with a base bindgen could not name, a template specialization, the engine's lookup answers no name |
| `special.volatile_copy_constructor` | the engine keeps no slot for a copy constructor from a volatile source |
| `special.volatile_move_constructor` | the engine keeps no slot for a move constructor from a volatile source |

A fact name matches an entry when it equals it or starts with it and a dot.

Values that stand for no answer:

| Fact = value | Side | Reason |
|---|---|---|
| `exception.kind = implicit` | Engine | libclang reports a defaulted member's specification before Clang evaluated it |
| `special.undeclared = true` | Extractor | Clang declared no implicit member of the class, so the extractor has no answer for an empty slot |

## Output files

The out directory is created if needed. Three files are written, all
tab-separated.

`summary.tsv`:

1. A header line `group` and the seven verdict names.
2. One line per group that has any finding, in name order, with the count
   for each verdict.
3. An empty line, `units`, then one line per outcome: the outcome up to the
   first `:` and the number of units.
4. An empty line, `absent by design`, then one line per entry:
   `<fact>\t<side>\t<reason>`, then `<fact> = <value>\t<side>\t<reason>` for
   the absent values.

`findings.tsv`: one line per finding that is not `same`.

| Column | Contents |
|---|---|
| 1 | Unit id |
| 2 | Verdict |
| 3 | JSON `{"clang", "engine", "entity", "fact"}`. `clang` and `engine` are the two values as text or null |

`units.tsv`: one line per unit.

| Column | Contents |
|---|---|
| 1 | Unit id |
| 2 | `compared`, `nothing_selected`, `engine_read_nothing`, `unstable_state` or `failed: <message>`. Newlines and tabs in the message are replaced by spaces |

## A worked investigation

This investigation uses the capture from [Running it](#running-it). Every
line quoted is real output.

`findings.tsv` held these lines for unit `34331-1`:

```text
34331-1	differs	{"clang":"implicit","engine":"not_present","entity":"special fx_D","fact":"special.const_copy_constructor"}
34331-1	differs	{"clang":"true","engine":"false","entity":"special fx_D","fact":"special.destructor_trivial"}
34331-1	differs	{"clang":"implicit","engine":"not_present","entity":"special fx_D","fact":"special.move_constructor"}
34331-1	engine_only	{"clang":null,"engine":null,"entity":"special FxTI","fact":"special.entity"}
34331-1	clang_only	{"clang":"function","engine":null,"entity":"fn fx_T::get(i32) const","fact":"entity"}
```

Step 1: find the input. The `input` record of the unit holds the header and
the file `input.h`:

```cpp
template <typename T> struct fx_T {
    T w{};
    int32_t FX_PM get(int32_t n) const { return n + 1; }
    ...
};
struct fx_D : fx_T<int32_t> {};
```

The unit's `select` is `["fx_D"]`. The fixture is in
`integration-tests/tests/calling_convention_test.rs`. Its directives include
`concrete!("fx_T<int32_t>", FxTI)`.

Step 2: read the engine's records for the unit. `grep '"unit":"34331-1"'` on
the records file gave:

```text
…parity_facts.rs:176:9	entity	{"abstract":false,"align":4,"bases":{"count":1,"instantiations":[{"public":true,"spelling":"fx_T<int>","virtual":false}],"named":[]},"class_key":"Struct","cpp":"fx_D",…,"size":4,"unit":"34331-1"}
…parity_facts.rs:199:5	special_members	{"const_copy_constructor":"not_present","const_move_constructor":"not_present","cpp":"fx_D","default_constructor":"implicit","destructor":"implicit","destructor_is_trivial":false,"move_constructor":"not_present","non_const_copy_constructor":"not_present","unit":"34331-1"}
…parity_facts.rs:199:5	special_members	{…,"cpp":"FxTI",…,"move_constructor":"not_present",…}
…parity_facts.rs:238:9	inherited	{"access":null,"cpp":"fx_D","from":null,"name":"*","path":null,"state":"unknown","unit":"34331-1"}
```

Step 3: run the extractor on the same request. The request was rebuilt from
the input record as the comparer builds it and piped into `autocxx-clang`.
For `fx_D` the extractor reported every slot `implicit` and not deleted. Its
implicit copy constructor takes `const fx_D &`. Its destructor is trivial.
Its base `fx_T<int>` is a full record with `completion: already_complete`.

Step 4: decide which side is right.

Paragraph numbers are those of C++20 (N4861).

- `fx_D` declares no special member. By [class.copy.ctor]/6 it gets an
  implicit copy constructor. By [class.copy.ctor]/7 its form is
  `fx_D(const fx_D&)`, because its base has a copy constructor taking
  `const fx_T<int>&`. By [class.copy.ctor]/8 it also gets an implicit move
  constructor: it has no user-declared copy constructor, copy assignment,
  move assignment or destructor.
- By [class.dtor]/8 its destructor is trivial. It is not user-provided and
  not virtual. The destructors of its base and members are trivial:
  `fx_T<int>` holds one `int`.

The extractor is right on all three facts. The engine wrote `not_present`
and `false` for `fx_D` because its answers for the base `FxTI` are
`not_present` and `false`. The inherited row `*` with state `unknown` shows
that the engine could not name the base. Which engine rule produced the
`FxTI` row was not traced.

Step 5: the one-sided entities. `special FxTI` is the engine's name for the
specialization `fx_T<int>`. The comparer does not translate names chosen by
`concrete!`, so the extractor's `special fx_T` and the engine's
`special FxTI` do not meet. `fn fx_T::get(i32) const` is a member of
`fx_T<int>`: user-header records reached as bases are full on the extractor
side, so their members are reported. The engine's records for this unit hold
no function at all.

So unit `34331-1` shows one engine analysis defect (special members of a
class with a specialization as base) and one comparer gap (`concrete!`
names).

## Adding a fact

1. **Engine side.** Write the value into the record that holds the entity in
   [`parity_facts.rs`](../../engine/src/conversion/parity_facts.rs):
   `function`, `structure` or the enum branch of `entity`. For special
   members, add it to `ItemsFound::parity_facts` in
   `engine/src/conversion/analysis/fun/implicit_constructors.rs`.
2. **Engine facts.** Read it in `engine_facts` in
   [`facts.rs`](../../tools/clang-parity/src/facts.rs) and insert it under a
   fact name such as `record.my_fact`. Translate engine spellings to the
   extractor's terms there.
3. **Extractor facts.** Insert the same fact name in `clang_facts`,
   `record_facts`, `function_facts` or `enum_facts`, from the IR-1 field.
4. **Group.** If the prefix is new, map it in `group()` in
   [`compare.rs`](../../tools/clang-parity/src/compare.rs). An unmapped fact
   lands in `other`.
5. **One side cannot have it.** Add an entry to `ABSENT_BY_DESIGN` with the
   side and the reason, or to `ABSENT_VALUES` for a value that means no
   answer.
6. **Test.** Add a case or an expectation to `CASES` in
   `tools/clang-parity/tests/common/mod.rs`: a header, directives and
   `(entity, fact, verdict)` triples. Run the end-to-end test with
   `AUTOCXX_CLANG_PATH` set and `AUTOCXX_PARITY_SAVE=tests/saved` to write
   the saved records and response for the offline test. Then run
   `cargo test -p autocxx-clang-parity` without the extractor to check the
   offline test.
