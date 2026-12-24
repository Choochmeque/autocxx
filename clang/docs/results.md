# Results of the full comparison run

This page reports one comparison run over every integration-test fixture.
It gives the counts per fact group, explains each kind of difference with a
real example and says which side is right. Differences fall into four
classes: defects on the bindgen path, gaps in the comparer, defects in the
extractor and cases that are not understood yet.

That run is macOS ARM64 with LLVM 21. The last section,
[Other hosts and LLVM 22](#other-hosts-and-llvm-22), compares it with runs
against LLVM 22 on macOS ARM64, Linux ARM64 and Windows ARM64.

## Contents

- [Conditions](#conditions)
- [Units](#units)
- [Counts per fact group](#counts-per-fact-group)
- [Absent by design](#absent-by-design)
- [Not selected](#not-selected)
- [Refused by the engine](#refused-by-the-engine)
- [Differences](#differences)
  - [Special members](#special-members)
  - [Type facts](#type-facts)
  - [Entities present on one side](#entities-present-on-one-side)
  - [Enumerators](#enumerators)
  - [Bases](#bases)
  - [Record fields and layout](#record-fields-and-layout)
  - [Function qualifiers](#function-qualifiers)
  - [Inherited members](#inherited-members)
  - [Exception specifications](#exception-specifications)
- [Defects on the bindgen path](#defects-on-the-bindgen-path)
- [Gaps in the comparer](#gaps-in-the-comparer)
- [Extractor crash: deduced auto in a function template](#extractor-crash-deduced-auto-in-a-function-template)
- [Extractor defect: a fatal error during extraction](#extractor-defect-a-fatal-error-during-extraction)
- [Capture gap: absolute includes](#capture-gap-absolute-includes)
- [Not understood](#not-understood)
- [Other hosts and LLVM 22](#other-hosts-and-llvm-22)
  - [Conditions per host](#conditions-per-host)
  - [Units per host](#units-per-host)
  - [Counts per fact group on Linux](#counts-per-fact-group-on-linux)
  - [What LLVM 22 changes](#what-llvm-22-changes)
  - [What Linux changes](#what-linux-changes)
  - [What Windows changes](#what-windows-changes)
  - [Known extractor defects on LLVM 22](#known-extractor-defects-on-llvm-22)

## Conditions

| Item | Value |
|---|---|
| Host | macOS ARM64 |
| LLVM | 21.1.8, linked dynamically against `libclang-cpp` and `libLLVM` |
| Capture | `AUTOCXX_TEST_ENGINE_ONLY=1 AUTOCXX_CLANG_PARITY=<records.tsv> cargo test -j4 -p autocxx-integration-tests --test integration_tests` with no filter |
| Fixtures | 3,404 run: 3,403 passed, 1 ignored |
| Capture time | 2,593.52 s (43.2 min) with 4 jobs |
| Comparer | `cargo run -q -j4 -p autocxx-clang-parity -- <records.tsv> <out> 4` |
| Findings | 238,048 rows in `findings.tsv` |

The capture and the comparer are described in
[comparison.md](comparison.md). The counts below are copied from the run's
`summary.tsv`. Every per-fact count in this page was recounted from
`findings.tsv` and sums to its group total.

## Units

A unit is one translation unit the engine parsed: one `include_cpp!` block
of one fixture. A fixture can have several.

| Status | Units | Meaning |
|---|---|---|
| `compared` | 3,930 | Both sides answered and the facts were compared |
| `nothing_selected` | 140 | The engine asked for no name, so there was nothing to send |
| `engine_read_nothing` | 34 | The extractor answered but the engine recorded no entity |
| `failed` | 4 | The extractor or the client gave no usable answer |
| Total | 4,108 | |

The four failures:

| Unit | Message | Cause |
|---|---|---|
| `74639-3470` | the extractor was killed by a signal | [Crash on a dependent `auto`](#extractor-crash-deduced-auto-in-a-function-template) |
| `74639-3968` | the extractor was killed by a signal | The same crash |
| `74639-2618` | invalid graph: decl id 2154 is out of range (0 rows) | [Fatal error during extraction](#extractor-defect-a-fatal-error-during-extraction) plus a client defect |
| `74639-1657` | the parse stopped at a fatal error: … `primary.hpp` file not found | [Absolute include](#capture-gap-absolute-includes) |

## Counts per fact group

| Group | same | differs | engine_only | clang_only | absent_by_design | engine_refused | not_selected |
|---|---|---|---|---|---|---|---|
| access | 10,938 | 0 | 10 | 54 | 0 | 0 | 0 |
| bases | 5,013 | 29 | 0 | 15 | 0 | 0 | 0 |
| engine_refusals | 0 | 0 | 0 | 0 | 0 | 13,612 | 0 |
| enum | 1,084 | 17 | 0 | 0 | 0 | 0 | 0 |
| exception_spec | 12,791 | 1 | 0 | 0 | 13,094 | 0 | 0 |
| fields | 9,008 | 342 | 26 | 66 | 0 | 0 | 0 |
| identity_and_kind | 58,686 | 0 | 1,392 | 1,310 | 0 | 0 | 152,183 |
| identity_keys | 0 | 230 | 0 | 0 | 25,968 | 0 | 0 |
| inherited_members | 2,698 | 78 | 377 | 399 | 804 | 0 | 5 |
| layout | 25,199 | 11 | 0 | 129 | 9,550 | 0 | 0 |
| method_qualifiers | 65,657 | 9 | 0 | 0 | 6,630 | 0 | 0 |
| signature | 38,497 | 332 | 0 | 0 | 0 | 0 | 0 |
| special_members | 39,892 | 1,234 | 468 | 461 | 9,167 | 0 | 45 |

Of the facts that both sides could report, 269,463 are `same` and 2,283 are
`differs`. The one-sided columns are explained below.

## Absent by design

A fact is `absent_by_design` when one side has no way to know it. The
reasons are the comparer's own texts. "Side" is the side that lacks the
fact.

| Fact | Side | Count | Reason |
|---|---|---|---|
| `identity.usr` | Engine | 25,968 | the engine has a USR only for class template members |
| `exception.noexcept` | Engine | 12,943 | the engine keeps the exception specification as written; the resolved answer exists only for function types inside signatures |
| `special.assignment` | Engine | 9,138 | the engine keeps `operator=` with its class, not as a function |
| `method.explicit` | Engine | 6,630 | the engine's function facts do not carry `explicit` |
| `record.data_size` | Engine | 5,051 | bindgen reports size and alignment only |
| `record.field_offset` | Engine | 4,353 | bindgen is run with layout tests off and the engine keeps no field offsets |
| `inherited.entity` | Engine | 804 | for a class with a base bindgen could not name, a template specialization, the engine's lookup answers no name |
| `exception.kind = implicit` | Engine | 151 | libclang reports a defaulted member's specification before Clang evaluated it |
| `record.bitfield` | Engine | 146 | bindgen packs bitfields into storage units and the engine keeps the units |
| `special.volatile_copy_constructor` | Engine | 19 | the engine keeps no slot for a copy constructor from a volatile source |
| `special.volatile_move_constructor` | Engine | 10 | the engine keeps no slot for a move constructor from a volatile source |
| `special.trivial` | Engine | 0 | the engine has triviality only for the destructor, from its own analysis |
| `special.undeclared = true` | Clang | 0 | Clang declared no implicit member of the class, so the extractor has no answer for an empty slot |

These rows sum to the `absent_by_design` column: identity_keys 25,968;
exception_spec 13,094; special_members 9,167; layout 9,550;
method_qualifiers 6,630; inherited_members 804.

## Not selected

`not_selected` counts declarations that one side reported although nothing
asked for them by name. Both sides produce them.

| Fact | Engine side | Clang side | Total |
|---|---|---|---|
| `entity` | 139,643 | 12,540 | 152,183 |
| `special.entity` | | | 45, both values null |
| `inherited.entity` | 0 | 5 | 5 |

The engine side is large because bindgen walks every declaration in the
headers it is given. The extractor reports only the closure of what was
selected. Neither is a difference in meaning.

## Refused by the engine

All 13,612 `engine_refused` findings are the `ignored` fact: the engine
recorded that it would not bind the declaration. The most frequent reasons
in the capture are below. The texts are shortened.

| Reason | Records |
|---|---|
| Names containing `__` are reserved | 11,583 |
| bindgen could not represent this C++ type (opaque) | 2,081 |
| Union are not supported | 292 |
| hidden by same-name type | 31 |
| `_bindgen_ty_N` name | 30 |
| static data whose type autocxx can't represent | 25 |
| unavailable | 10 |
| multiple different APIs | 10 |

These counts are records in the capture, not findings. A record can be
refused in more than one unit.

## Differences

Each section gives the per-fact recount, how the findings were grouped, a
real example and which side is right. C++ references are to N4861 (C++20).

### Special members

1,234 `differs`, 468 `engine_only`, 461 `clang_only`.

| Fact | differs | Main transition (engine → Clang) |
|---|---|---|
| `special.move_constructor` | 445 | 417 not_present → implicit; 12 implicit → not_present; 7 public → not_present; 5 not_present → public; 3 → private; 1 → protected |
| `special.destructor_trivial` | 324 | 256 false → true; 68 true → false |
| `special.const_copy_constructor` | 299 | 273 not_present → implicit; 15 public → not_present; 8 implicit → not_present; 3 other |
| `special.default_constructor` | 154 | 151 not_present → implicit; 3 other |
| `special.const_move_constructor` | 10 | |
| `special.non_const_copy_constructor` | 2 | |

Grouping: findings were counted by fact and by the pair of values.

**Example, move constructor (bindgen path defect).** Unit `74639-77`.
`nu_Outer` derives publicly from `nu_Tail` and has a member of type
`nu_Cls`. `nu_Cls` has a user-declared destructor `~nu_Cls() {}`, so it has
no move constructor ([class.copy.ctor]/8). `nu_Outer` declares none of the
five special members, so it gets an implicit move constructor
([class.copy.ctor]/8). It is not deleted: [class.copy.ctor]/10 deletes it
only if overload resolution for a member's move fails and here it picks
`nu_Cls`'s copy constructor. Clang reports `implicit`. The engine reports
`not_present`. **Clang is right.** The engine's rule in
`engine/src/conversion/analysis/fun/implicit_constructors.rs` (about lines
1726–1786) requires each field to have a callable move constructor. That is
the source of the 417 rows of this shape.

**Example, specialization base (bindgen path defect).** Unit `74639-102`
(`34331-1` in the small capture of [comparison.md](comparison.md)). `fx_D`
derives from `fx_T<int32_t>`. The engine reports `not_present` for the
constructors and `false` for destructor triviality. Clang reports the
implicit members. **Clang is right**: [class.copy.ctor]/6, /7, /8 and
[class.dtor]/8 apply to `fx_D` whatever its base is. The engine cannot read
the members of a base bindgen made opaque. The worked investigation is in
[comparison.md](comparison.md).

`destructor_trivial` and `default_constructor` were not split further per
finding. The two examples above show the two causes seen. Whether all 324
and 154 rows have one of these causes is unknown.

### Type facts

| Fact | differs | engine_only | clang_only |
|---|---|---|---|
| `record.field_type` | 307 | 26 | 51 |
| `function.params` | 230 | | |
| `function.return` | 102 | | |
| `identity.signature_key` | 230 | | |

`signature_key` is built from the parameter types, so its 230 rows mirror
the 230 `params` rows. The 869 type `differs` rows were grouped by these
rules, applied in order to the two type texts:

| Class | Count | Rule | Real example (engine / Clang) | Right side |
|---|---|---|---|---|
| opaque_blob | 536 | engine text has `__BindgenOpaqueArray` | `__BindgenOpaqueArray8<[u8; 32]>` / `std::function<fn(i32) -> i32>` | Clang. bindgen made the type opaque |
| template_args_differ | 113 | same after stripping template arguments | `Handle<Item>` / `Handle<Item, TagA>`; `Range<std::set>` / `Range<std::set<Item>>` | Clang |
| union_field | 30 | engine text has `__BindgenUnionField` | | Clang. bindgen's union wrapper |
| scope_differs | 23 | same after stripping scopes, both scoped | nested class of a specialization | Comparer gap |
| unread_marker | 18 | engine text has `__bindgen_marker` | `HiddenClassArgument` | Clang. The engine did not read the marker |
| std_typedef_name | 13 | `std::string` against `basic_string` | `std::string` / `std::basic_string<char>` | Same type. Comparer gap |
| scope_lost | 11 | engine text lacks the scope | `EnumNode` / `ByEnum::EnumNode` | Clang |
| anonymous_type_name | 6 | `__bindgen_ty_`, `(unnamed` or `(anonymous` | | Comparer gap |
| atomic_as_value | 5 | `std::atomic` on the Clang side only | | Clang |
| other | 114 | none of the above | see below | mixed |

Items in `other` that were looked at:

- An alias template `Id<i32>` against `i32`. Same type. Comparer gap.
- `&(const [const u32; 4])` against `&(const [u32; 4])`. Same type: cv on an
  array applies to its elements ([basic.type.qualifier]). Comparer gap.
- `[char; 8]` against `[char; 9]` in unit `74639-373`. The fixture uses a
  `rustbindgen replaces` annotation. By design.
- `u8` against `Narrow<?3>`. Not investigated.

The rest of `other` was not classified per finding.

**Example, template_args_differ.** Unit `74639-288`. The field `Holder::f`
has a type spelled through an alias `Flip` that swaps its arguments: the
engine gives `E<X, Y>` where Clang gives `E<Y, X>`. Unit `74639-1797` shows
the same alias inside `std::map`, where the engine also drops the
arguments of `std::map`.
**Clang is right**: an alias template is replaced by its type with the
arguments substituted ([temp.alias]/2). Why the engine keeps the order of
the alias is unknown.

### Entities present on one side

1,392 `engine_only` and 1,310 `clang_only` `entity` findings. They were
bucketed by the name and kind of the entity:

| Side | Bucket | Count |
|---|---|---|
| engine_only | operator name, which a selector cannot name | 114 |
| engine_only | function | 671 |
| engine_only | record | 252 |
| engine_only | typedef | 311 |
| engine_only | enum | 44 |
| clang_only | anonymous name | 36 |
| clang_only | specialization name | 8 |
| clang_only | function | 721 |
| clang_only | record | 468 |
| clang_only | typedef | 60 |
| clang_only | enum | 17 |

26 function findings have the same name on both sides and were not paired.
Unit `74639-3719` is one: the `subclass!` name
`MyObserverCpp_As_Observer_UniquePtr` is an engine name with no C++
declaration behind it. The operator bucket is an extractor limit: a selector
cannot name an operator ([extractor.md](extractor.md)). The function,
record, typedef and enum buckets were not split per finding. Their causes
are unknown beyond the named cases in [Gaps in the comparer](#gaps-in-the-comparer).

For `special.entity`, 468 findings are engine_only: classes for which only
the engine reported special members. 461 are clang_only: 11 on anonymous
records and 450 others. These were not split further. Their causes are
unknown.

### Enumerators

17 `enum.enumerators` differ.

| Count | Case | Real example | Right side |
|---|---|---|---|
| 4 | Enum with `bool` underlying type | `demo::Flag` (2), `nt_Flag`, `nt_Bool` | Same values. Comparer gap: the engine writes `false` and `true` and the comparer strips trailing letters from engine values, leaving an empty value |
| 6 | Enumerator with a duplicate value missing on the engine side | `Plain` (5) with `PlainAlias = 1`; `ul_r::Tone` with `Deep = 1` | Clang. The engine records Rust enum variants, which drop aliases |
| 1 | Enumerators named `operator_bitor` | `enum class Tone : uint32_t { Low = 1, operator_bitor = 1, operator_bitor1 = 1 };` | Clang. The engine has only `Low = 1`. Likely the same alias drop |
| 1 | Enumerator named `type_` | `ul_r::KE` | Same. Comparer gap: `unescaped()` turns the C++ name `type_` into `type` |
| 5 | Enum inside a class template | `template <typename T> class dt_TB { enum Kind : uint32_t { KA = 3u }; };` with `dt_List : public dt_TB<uint32_t>` | Clang: `KA = 3`. The engine reports `KA = 0`. Cause unknown |

### Bases

29 `record.bases` differ, 15 `clang_only`.

| Case | Real example (engine / Clang) | Right side |
|---|---|---|
| Base named by an alias | `fx_AbstractAlias` / `fx_AbstractOriginal`; `BaseAlias` / `Base`; `TdAlias` / `TdMid`; `dt_TBAlias` / `dt_TB<u32>` | Same base. Comparer gap: named bases are not alias-normalised |
| Base the engine cannot name | `?` / `FxAlloc<std::pair<const i32, i32>>` for `PairAlloc`; `?` / `std::vector<u32>` for `fx_Template` | Clang. Bindgen path defect |
| Standard typedef as base | `std::string` / `std::basic_string<char>`; `std::true_type` / `std::integral_constant<bool, ?1>` | Same base. Comparer gap |
| Template arguments without scope | `pa::RayT<Point, Ray>` / `pa::RayT<pa::Point, pa::Ray>` | Same base. Comparer gap: arguments of a spelled type are not qualified |
| Base missing on the engine side | `fx_EbMiddleA`: none / `fx_EbRootA` | Clang |
| Different virtual base | `Derived`: `Base` / `Owner` | Not investigated |

### Record fields and layout

| Fact | differs | clang_only |
|---|---|---|
| `record.fields` | 35 | 15 |
| `record.size` | 10 | 9 |
| `record.align` | 1 | 9 |
| `record.abstract` | | 37 |
| `record.class_key` | | 37 |
| `record.final` | | 37 |

**fields.** `fx_BareUnion`: the engine lists `m o bindgen_union_field`
where Clang lists `m o`. The comparer drops bindgen's own fields by name and
misses this one. Comparer gap. `fx_GuardedBase`, `fx_NineReal` and
`fx_Small` (units `74639-373` and `74639-374`) use `rustbindgen replaces`.
By design.

**abstract, class_key and final.** The 37 rows are records the engine
recorded without these facts. Examples are `ByEnum::Node` and
`ByField::Node`: nested classes of specializations. Comparer gap: their
names do not pair.

**size and align.** The 10 size and 1 align differences were not
investigated per finding.

### Function qualifiers

| Fact | differs |
|---|---|
| `function.deleted` | 8 |
| `function.defaulted` | 1 |

**Example.** `DefaultedButDeletedCopy` and the copy constructor of `Stream`.
Clang reports `deleted`: a defaulted copy constructor that cannot copy a
subobject is defined as deleted ([class.copy.ctor]/10). The engine records
what was written: `= default`. The two sides answer different questions.
Comparer gap. The one `function.defaulted` row is
`MemberDefaulted::operator==`, declared `= default`: Clang true, engine
false. Not investigated.

### Inherited members

| Fact | differs | engine_only | clang_only |
|---|---|---|---|
| `inherited.entity` | | 320 | 376 |
| `inherited.from` | 40 | 22 | 7 |
| `inherited.state` | 25 | | |
| `inherited.path` | 13 | 22 | 3 |
| `inherited.access` | | 13 | 13 |

The engine side comes from
`engine/src/conversion/analysis/fun/parity_inherited.rs`. The one-sided
entities were not split per finding.

- `inherited.state` for `dq_D::pick` (unit `74639-167`) and `dq_D2::pick`
  (unit `74639-169`): Clang reports `hidden`, the engine `visible`. Not
  investigated. Other units show `hidden` against `visible` and `ambiguous`
  against `visible` for other names. They were not investigated either.
- `inherited.from` for `inh_MD::foo`: Clang gives `inh_MA inh_MB`, the
  engine `inh_MB`. Not investigated.

### Exception specifications

One `exception.kind` differs: `Observer::foo() const` in unit `74639-2883`.
Clang reports `noexcept(expr)` and the engine `noexcept`. The same method
appears in many other units without this difference. Not understood.

## Defects on the bindgen path

These are cases where Clang is right and the engine, fed by bindgen, is
wrong.

| Defect | Rows | Where |
|---|---|---|
| Implicit move constructor wrongly absent when a member has only a copy constructor | 417 `move_constructor` | `engine/src/conversion/analysis/fun/implicit_constructors.rs` |
| Special members of a class with a specialization base unknown | part of `special_members` | bindgen makes the base opaque |
| Enumerators with a duplicate value dropped | 6 or 7 `enum.enumerators` | Rust enum variants |
| Opaque types where Clang has the real type | 536 type facts | bindgen opacity |
| Template arguments lost | 113 type facts | |
| Bases the engine cannot name | 10 `record.bases` | |

## Gaps in the comparer

These are cases where both sides mean the same thing and the comparer does
not see it, or where the two sides answer different questions.

| Gap | Example |
|---|---|
| `bool` enum values stripped to empty | `demo::Flag` |
| `type_` unescaped to `type` | `ul_r::KE` |
| Named bases not alias-normalised | `fx_AbstractAlias` |
| Union wrapper field not filtered | `fx_BareUnion` |
| cv on array elements not normalised | `&(const [const u32; 4])` |
| `concrete!` and `subclass!` names not translated | `MyObserverCpp_As_Observer_UniquePtr` |
| Nested classes of specializations do not pair | `ByEnum::Node` |
| Anonymous names do not pair | 36 clang_only entities |
| Standard typedef names not resolved | `std::string` |
| Template arguments of spelled types not qualified | `pa::RayT<Point, Ray>` |
| Semantic deletion compared with the written `= default` | `DefaultedButDeletedCopy` |

## Extractor crash: deduced auto in a function template

Units `74639-3470` and `74639-3968` kill the extractor with SIGSEGV. A
bisection of the selectors found one name: `std::__shift_to_unsigned`. A
minimal reproducer:

```cpp
namespace n { template <class T> constexpr auto f(T x) { return x; } }
```

Selecting `n::f` makes the extractor exit with code 139. Under lldb the
fault is `EXC_BAD_ACCESS` at address 0 in `Extractor::typeId`, through the
inlined `collapse()`. The code at `clang/extractor/src/extract.cpp` lines
538–539 is:

```cpp
      } else if (const auto *Au = dyn_cast<AutoType>(P); Au && Au->isDeduced()) {
        Inner = Au->getDeducedType();
```

For an `auto` return type that depends on a template parameter,
`isDeduced()` is true and `getDeducedType()` returns a null `QualType`. The
null type is then used. A fix must treat a dependent `auto` as not deduced.

## Extractor defect: a fatal error during extraction

Unit `74639-2618` ends with the client error
`invalid graph: decl id 2154 is out of range (0 rows)`. The extractor exits
with code 2 and status `error`, code `fatal_error`. There are three
separate defects.

1. **Operator selectors routed to instantiations.** The selectors
   `std::operator<` and `std::operator<=` contain `<`. `canonicalise()` in
   `clang/extractor/src/request.cpp` (line 114) treats a selector with `<` as
   an instantiation. The synthetic line
   `using __autocxx_inst_0 = std::operator<;` then gives "expected a type"
   and "expected ';' after alias declaration". These 4 errors are
   attributed to instantiations 0 and 1.
2. **Completing undefined specializations.** The completion pass calls
   `RequireCompleteType` on selected std specializations that have no
   definition in the translation unit: `basic_filebuf<char>`,
   `basic_fstream<char>`, `basic_ios<char>`, `basic_istream<char>` and
   more. They are declared by `<iosfwd>` typedefs and `<fstream>` is not
   included. Each emits "implicit instantiation of undefined template".
   Clang's error limit is reached and it emits the fatal "too many errors
   emitted, stopping now", attributed to decl 2267 in phase `extraction`.
3. **Client error path.** The client converts the refusal's diagnostics
   with tables built by `Tables::files_only`, which hold no decls. The first
   diagnostic attributed to a decl fails the graph check. The caller gets
   `Error::InvalidGraph` instead of `Error::Fatal` with the diagnostics.
   See [client.md](client.md).

## Capture gap: absolute includes

Unit `74639-1657` includes a header by an absolute path in a temporary
directory outside the include directories. The capture copies only the
include directories, so the extractor reports
`'…/primary.hpp' file not found`. This is a limit of the capture, not of
the extractor.

## Not understood

| Case | Where |
|---|---|
| Which engine rule produced the `FxTI` special-member row | [comparison.md](comparison.md) |
| Why the `Flip` alias keeps its argument order on the engine side | unit `74639-288` |
| Why `dt_TB::Kind::KA` is 0 on the engine side | 5 `enum.enumerators` |
| `dq_D::pick` and `dq_D2::pick` hidden against visible | units `74639-167`, `74639-169` |
| `inh_MD::foo` inherited from one base or two | `inherited.from` |
| `Observer::foo` `noexcept` against `noexcept(expr)` | unit `74639-2883` |
| The function, record, typedef and enum entity buckets | 1,392 and 1,310 one-sided entities |
| The `other` type class | 114 type facts |
| Whether all `destructor_trivial` and `default_constructor` rows have the two known causes | 324 and 154 rows |
| `record.size` and `record.align` differences | 11 rows |

## Other hosts and LLVM 22

The extractor was also built and run against LLVM 22.1.8 on three hosts.

| Host | LLVM | Comparison |
|---|---|---|
| macOS ARM64 | 22.1.8 | Full: the records of the run above, compared again. Nothing was captured again |
| Linux ARM64 (Ubuntu 25.10) | 22.1.8 | Full: a new capture of every fixture |
| Windows 11 ARM64 | 22.1.8 | Sample: a new capture of the fixtures whose names contain `function_pointer`, `conversion`, `inherit`, `enum`, `layout` or `special` |

On macOS LLVM 22 gives the same counts as LLVM 21 in every fact group. On
Linux and Windows the counts differ, mostly because the standard library
and the target differ. Every difference was traced. None is a new extractor
defect.

### Conditions per host

| Item | macOS ARM64 | Linux ARM64 | Windows 11 ARM64 |
|---|---|---|---|
| LLVM | Official archive `LLVM-22.1.8-macOS-ARM64.tar.xz` | Official archive `LLVM-22.1.8-Linux-ARM64.tar.xz` | Official package `clang+llvm-22.1.8-aarch64-pc-windows-msvc.tar.xz` |
| Compiler for the extractor | Apple Clang | GCC 15.2. Clang 22.1.8 from the archive also builds it | clang-cl 22.1.8 with MSVC 14.52 (Visual Studio Build Tools 2026), Windows SDK 10.0.26100 |
| Linking | Static component libraries, through LLVM 22's `libLTO` | Static component libraries, system linker | Static component libraries, static runtime |
| C++ standard library of the fixtures | libc++ of the SDK | libstdc++ of GCC 15, glibc 2.42 | The MSVC standard library |
| Build with `AUTOCXX_CLANG_WERROR=ON` | No warnings | No warnings, with GCC 15 and with Clang 22 | No warnings under `/W4 /WX` |
| Crate tests with the extractor | process 38, acceptance 21, comparer unit 22, offline 1, end-to-end 8: all passed | The same | The same |
| Acceptance snapshots | Match | Match byte for byte | Match |
| Capture | None. The records of the LLVM 21 run | 3,404 fixtures run: 3,403 passed, 1 ignored | 433 fixtures run |
| Capture time, engine-only | | 1,242 s with 4 threads. A repeat took 685 s | 964 s with 5 threads |
| Findings | 238,048 rows | 183,318 rows | |

The acceptance tests parse for `x86_64-unknown-linux-gnu`, so their
snapshots do not depend on the host.

### Units per host

The two full runs beside the run above:

| Status | macOS ARM64, LLVM 21 | macOS ARM64, LLVM 22 | Linux ARM64, LLVM 22 |
|---|---|---|---|
| `compared` | 3,930 | 3,930 | 3,931 |
| `nothing_selected` | 140 | 140 | 140 |
| `engine_read_nothing` | 34 | 34 | 34 |
| `failed` | 4 | 4 | 2 |
| Total | 4,108 | 4,108 | 4,107 |

On macOS with LLVM 22 `summary.tsv` is identical. `findings.tsv` has the same
238,048 rows with the same verdicts. Five rows differ in one spelling. See
[What LLVM 22 changes](#what-llvm-22-changes).

On Linux one fixture does not run: it needs Clang or MSVC as the C++
compiler, because GCC cannot compile its classes. So there are 4,107 units.
The two units that crash on macOS compare on Linux, so `compared` is one
higher.

The Windows sample beside the same filter run on macOS with LLVM 21:

| Status | macOS ARM64, LLVM 21 | Windows 11 ARM64, LLVM 22 |
|---|---|---|
| Fixtures run | 441 | 433 |
| `compared` | 502 | 493 |
| `nothing_selected` | 41 | 41 |
| `engine_read_nothing` | 5 | 5 |
| `failed` | 1 | 1 |
| Capture time, engine-only | 761 s, 4 threads | 964 s, 5 threads |

Some fixtures run on macOS only: those about `__int128`,
`[[no_unique_address]]` and the Microsoft bitfield layout. The failed unit
is the same on both hosts: a header included by an absolute path outside the
include directories ([Capture gap](#capture-gap-absolute-includes)).

### Counts per fact group on Linux

| Group | same | differs | engine_only | clang_only | absent_by_design | engine_refused | not_selected |
|---|---|---|---|---|---|---|---|
| access | 10,177 | 0 | 11 | 58 | 0 | 0 | 0 |
| bases | 4,652 | 32 | 1 | 15 | 0 | 0 | 0 |
| engine_refusals | 0 | 0 | 0 | 0 | 0 | 10,010 | 0 |
| enum | 1,093 | 17 | 0 | 0 | 0 | 0 | 0 |
| exception_spec | 13,069 | 1 | 0 | 0 | 13,412 | 0 | 0 |
| fields | 7,817 | 338 | 28 | 70 | 0 | 0 | 0 |
| identity_and_kind | 58,678 | 0 | 1,192 | 1,315 | 0 | 0 | 102,209 |
| identity_keys | 0 | 231 | 0 | 0 | 26,141 | 0 | 0 |
| inherited_members | 2,700 | 78 | 554 | 404 | 790 | 0 | 67 |
| layout | 23,414 | 11 | 0 | 129 | 8,360 | 0 | 0 |
| method_qualifiers | 66,709 | 9 | 0 | 0 | 6,706 | 0 | 0 |
| signature | 39,376 | 347 | 0 | 0 | 0 | 0 | 0 |
| special_members | 37,400 | 1,289 | 489 | 466 | 8,455 | 0 | 83 |

Of the facts both sides could report, 265,085 are `same` and 2,353 are
`differs`. On macOS it was 269,463 and 2,283.

Counts per fact group of the Windows sample, macOS first:

| Group | same | differs | engine_only | clang_only |
|---|---|---|---|---|
| access | 1,093 / 1,058 | 0 / 0 | 0 / 2 | 2 / 2 |
| bases | 655 / 632 | 3 / 3 | 0 / 4 | 0 / 0 |
| enum | 741 / 729 | 12 / 12 | 0 / 0 | 0 / 0 |
| exception_spec | 1,425 / 1,435 | 0 / 0 | 0 / 0 | 0 / 0 |
| fields | 1,040 / 971 | 9 / 9 | 1 / 7 | 2 / 2 |
| identity_and_kind | 7,764 / 7,532 | 0 / 0 | 194 / 186 | 224 / 240 |
| inherited_members | 879 / 893 | 19 / 18 | 85 / 126 | 62 / 58 |
| layout | 3,290 / 3,195 | 0 / 0 | 0 / 0 | 18 / 0 |
| method_qualifiers | 7,076 / 7,162 | 0 / 0 | 0 / 0 | 0 / 0 |
| signature | 4,260 / 4,290 | 36 / 36 | 0 / 0 | 0 / 0 |
| special_members | 4,973 / 4,868 | 195 / 199 | 79 / 88 | 69 / 62 |

`engine_refused` is 1,351 on macOS and 652 on Windows. `not_selected` in
identity_and_kind is 15,982 and 9,582. Both come from the standard library:
the MSVC library declares fewer names in the headers the fixtures include
than libc++ does.

### What LLVM 22 changes

Clang 22 prints the name of an unnamed class differently. The extractor
takes qualified names from Clang's printer, so the graph shows the new
spelling.

| Declaration | LLVM 21 | LLVM 22 |
|---|---|---|
| A named member of an unnamed struct | `Holder::(anonymous struct)::Node` | `Holder::(unnamed struct)::Node` |
| The call operator of a lambda | `make_increment()::(anonymous class)::operator()` | `make_increment()::(lambda)::operator()` |

On macOS these are the five rows that differ: four in unit `74639-1803` and
one in unit `74639-1565`. Their verdicts do not change. The engine has no
entity for these names on either version. The comparer does not translate
names of unnamed classes ([Gaps in the comparer](#gaps-in-the-comparer)).
The graph needs a spelling of its own for unnamed classes and lambdas, so
that it does not change with the LLVM version.

Nothing else changes. The three branches of `compat.h` give the same graphs
as on LLVM 21. See [extractor.md](extractor.md#llvm-21-and-22).

### What Linux changes

**The standard library and the C library.** The engine side reads every
declaration of the headers it is given, so the system headers drive these
counts.

| Count | macOS (libc++, SDK) | Linux (libstdc++, glibc) | Why |
|---|---|---|---|
| `not_selected` entities | 152,183 | 102,209 | Fewer declarations in the system headers |
| `engine_refused` | 13,612 | 10,010 | Fewer reserved `__` names |
| `record.field_offset` of `__sig`, `__opaque` | 792 | 0 | Darwin's `pthread_mutex_t` layout |
| typedef `mbstate_t` engine_only | 221 | 0 | Darwin's C headers |

The two units that crash on macOS compare on Linux. Both select everything
the engine read from `<vector>` or `<array>`, so they reach libstdc++
internals. Almost every Linux-only finding on a standard-library name comes
from them. They are of kinds already known on macOS. One example each:

- Opaque on the engine side: `__gnu_cxx::__normal_iterator` and
  `std::_List_const_iterator` returned by value give 12 more
  `function.return` rows.
- Bases and fields missing on the engine side: `std::_Bit_iterator` has no
  base there. `std::_Bit_reference` has no fields there.
- Special members of empty function objects: the engine reports
  `not_present` for `__gnu_cxx::__ops::_Iter_less_iter` and its kin, Clang
  `implicit`. That is 13 or 14 more rows in each of four special-member facts.

One kind is new. `std::__do_is_implicitly_default_constructible_impl`
declares `static false_type __test(...)`. Clang reports `variadic: true`, the
engine `false` (2 rows). Clang is right. The cause on the engine side is not
investigated.

`std::vector<bool>` is 40 bytes with libstdc++ and 24 with libc++, so the
opaque spelling on the engine side differs. `std::atomic<T>` fields go the
other way: with libc++ 6 `record.field_type` rows differ, with libstdc++
both sides agree.

**The target.** AArch64 Linux has a different ABI from Apple's.

- `uint64_t` is `unsigned long`, not `unsigned long long`. A conversion
  operator to it is named `operator unsigned long`.
- `va_list` is the structure `std::__va_list`. The engine spells it
  `__va_list`, Clang `std::__va_list`: 1 `function.params` row and 4
  `special.entity` rows. Comparer gap: the scope is not normalised.
- `max_align_t` is a record with two fields in Clang's own `stddef.h`.

**Builtin headers.** On Linux the first `clang` on `PATH` was a distribution
Clang 20, so both sides parsed with Clang 20's builtin headers ahead of
their own. A second capture with `CLANG_PATH` set to the archive's
`bin/clang` gave the same 183,318 findings with the same verdicts, apart
from temporary directory names. Why the captured arguments name another
Clang's headers is explained in
[extractor.md](extractor.md#builtin-headers-in-captured-arguments).

### What Windows changes

The graphs differ only where the platform differs. Facts of the MSVC target,
the same with LLVM 21 and 22:

| Fact | `x86_64-unknown-linux-gnu` | Windows ARM64 |
|---|---|---|
| Triple | `x86_64-unknown-linux-gnu` | `aarch64-pc-windows-msvc19.52.37032` |
| `long` | 64 bits | 32 bits |
| `wchar_t` | 32 bits | 16 bits |
| `long double` | 128 bits | 64 bits |
| C++ ABI | Itanium | Microsoft |
| `data_size` of an empty class | 1 | 0 |
| Underlying type of an unscoped enum with no fixed type and no negative value | `unsigned int` | `int` |

A class with a virtual base gets a virtual base table pointer at offset 0,
as the Microsoft ABI lays it out. The version suffix of the triple comes
from the Visual Studio on the machine. With no Visual Studio, Clang uses its
own default (`19.33.0` for LLVM 21). Run with the MSVC target, the
acceptance dumps from LLVM 21 and LLVM 22 differ only in that suffix.

Every difference between the sample on Windows and on macOS was traced. One
example each:

- **Standard library.** On Windows the engine reads `lconv`, `std::locale`,
  `std::_Locinfo` and `std::_Crt_new_delete` that the extractor does not
  reach. On macOS the same happens with `mbstate_t` and `std::exception`.
  libc++'s `std::map::value_compare` gives the 18 layout rows of macOS.
- **`long` is 32 bits.** A `std::map<int, F<long>>` parameter is spelled
  `F<i32>` on Windows and `F<i64>` on macOS.
- **The bindgen path.** A pointer to a member function of an ordinary class
  is 8 bytes under the Microsoft ABI and bindgen reports it as a plain
  function pointer. On macOS it is a 16-byte opaque array. The extractor
  reports a member pointer on both. bindgen also names `std::function` on
  Windows where on macOS it makes it an opaque byte array.
- **Classes the engine reads in part.** For `std::_Ctype_constants_base`
  (MSVC only) the engine reports no constructors and a non-trivial
  destructor. The extractor reports implicit constructors and a trivial
  destructor.
- **Anonymous names.** They contain the absolute path of the temporary
  header on both hosts, so they do not pair between hosts.

### Known extractor defects on LLVM 22

Both extractor defects of the run above reproduce on LLVM 22.

| Defect | macOS ARM64, LLVM 22 | Linux ARM64, LLVM 22 | Windows 11 ARM64, LLVM 22 |
|---|---|---|---|
| [Crash on a dependent `auto`](#extractor-crash-deduced-auto-in-a-function-template) | Units `74639-3470` and `74639-3968` crash as before | No fixture reaches it: the selector came from libc++'s `std::__shift_to_unsigned`, which libstdc++ does not have. The minimal reproducer still ends with exit code 139 | No unit of the sample reaches it |
| [Fatal error during extraction](#extractor-defect-a-fatal-error-during-extraction) | Unit `74639-2618` fails with the same message | The same fixture fails as `invalid graph: decl id 1115 is out of range (0 rows)`. Completing `basic_filebuf<char>`, `basic_ios<char>` and more reaches Clang's error limit | No unit of the sample reaches it |
