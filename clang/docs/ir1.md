# IR-1 reference

IR-1 is the graph of one translation unit that the extractor reports and the
`autocxx-clang` crate owns. It is a set of flat tables that refer to each other
by id. This page lists every Rust type and field of
[`clang/src/model.rs`](../src/model.rs), with the JSON name each field has on
the wire where it differs. It also explains the rules behind them.

## Contents

- [Shape of the graph](#shape-of-the-graph)
- [Ids](#ids)
- [Three-way answers](#three-way-answers)
- [TranslationUnit](#translationunit)
- [Tool, target and status](#tool-target-and-status)
- [Files and dependencies](#files-and-dependencies)
- [Diagnostics](#diagnostics)
- [Selectors, instantiations, constants and macros](#selectors-instantiations-constants-and-macros)
- [Declarations](#declarations)
- [Records](#records)
- [Special member slots](#special-member-slots)
- [Inherited members](#inherited-members)
- [Enums, aliases, namespaces, variables and class templates](#enums-aliases-namespaces-variables-and-class-templates)
- [Functions](#functions)
- [Exception specifications](#exception-specifications)
- [Types](#types)
- [Template arguments](#template-arguments)
- [Names and scopes](#names-and-scopes)
- [Overload sets and Sema work](#overload-sets-and-sema-work)
- [Invalid marking and partial status](#invalid-marking-and-partial-status)
- [Determinism](#determinism)
- [The text dump](#the-text-dump)
- [Where each C++ construct lands](#where-each-c-construct-lands)

## Shape of the graph

| Table | Row type | Id type | Accessor |
|---|---|---|---|
| Declarations | `Decl` | `DeclId` | `TranslationUnit::decls`, `decl(id)` |
| Types | `Type` | `TypeId` | `TranslationUnit::types`, `ty(id)` |
| Overload sets | `OverloadSet` | `OverloadSetId` | `TranslationUnit::overload_sets`, `overload_set(id)` |
| Files | `FileEntry` | `FileId` | `Files::entries`, `TranslationUnit::file(id)` |
| Path prefixes | `Prefix` | `PrefixId` | `Files::prefixes` |

Every other table is a list in request order or response order: selectors,
instantiations, constants, macros, diagnostics and the invalid declarations.

A class, enum or typedef in a type is never only text. It is
`Shape::Named` with the `DeclId` of its declaration. The spelling Clang wrote
is kept beside the structure for reading.

The module states that IR-1 is internal. It is versioned by
`autocxx_clang::PROTOCOL` (currently 1) and may change in any release.

## Ids

Each id type is a newtype over a crate-private `u32` with one method,
`index(self) -> usize`, the row's position in its table.

| Id | Row of |
|---|---|
| `DeclId` | `TranslationUnit::decls` |
| `TypeId` | `TranslationUnit::types` |
| `FileId` | `Files::entries` |
| `PrefixId` | `Files::prefixes` |
| `OverloadSetId` | `TranslationUnit::overload_sets` |

Ids are local to one `TranslationUnit`. An id from another unit may name
nothing, which is why lookups return `Option`. Before the crate hands out a
graph it checks every id against its table. Row `i` of the declarations,
types and overload sets must carry id `i`. The checks are listed in
[client.md](client.md#decoding-and-validation).

How the extractor assigns ids:

- A declaration gets the next id the first time anything needs it. The walk
  order is fixed: instantiations, then selectors, then constants, each list in
  byte order of its normalised names. So ids follow first need, not source
  order.
- A type gets the next id the first time it is used, after the rows it is
  built from. A canonical row always comes before a sugared row that points to
  it.
- A file gets the next id the first time a location names it. With a
  dependency list requested, every file the parse read gets an id in the
  order Clang entered it.
- Overload sets are numbered in order of their first member's id.

## Three-way answers

`Answer` is the answer to a yes-or-no fact.

| Variant | Wire | Meaning |
|---|---|---|
| `Yes` | `true` | Settled yes |
| `No` | `false` | Settled no |
| `Unresolved` | `null` | Clang could not settle it, for example the exception specification of a member of a dependent class |

An unresolved fact is never reported as `No`. A key missing from the wire is
a decoding error, not `Unresolved`.

| Method | Returns |
|---|---|
| `known(self) -> Option<bool>` | `Some(true)`, `Some(false)` or `None` |
| `is_yes(self) -> bool` | `true` only for `Yes` |
| `is_no(self) -> bool` | `true` only for `No` |

Fields typed `bool` are always settled. Examples are `Decl::invalid`,
`Record::implicit_members_declared` and `Cv::is_const`.

## TranslationUnit

All fields are crate-private. Read them through the accessors.

| Accessor | Type | Contents |
|---|---|---|
| `status()` | `ParseStatus` | `Ok` or `Partial` |
| `tool()` | `&ToolInfo` | The extractor that answered |
| `target()` | `&Target` | Target facts |
| `files()` | `&Files` | File table |
| `dependencies()` | `Option<&Dependencies>` | `None` when the request asked for none. Not the same as an empty list |
| `selectors()` | `&[SelectorResult]` | One per normalised selector |
| `instantiations()` | `&[Instantiation]` | One per normalised instantiation |
| `constants()` | `&[Constant]` | One per normalised constant name |
| `macros()` | `&[Macro]` | Macros of non-system files |
| `decls()` | `&[Decl]` | Declaration table |
| `types()` | `&[Type]` | Type table |
| `overload_sets()` | `&[OverloadSet]` | Overload set table |
| `invalid_decls()` | `&[DeclId]` | Declarations not to trust. See [Invalid marking](#invalid-marking-and-partial-status) |
| `diagnostics()` | `&[Diagnostic]` | Every diagnostic Clang emitted |
| `sema_work()` | `SemaWork` | Counts of Sema work |
| `timing()` | `Option<Timing>` | Present when the request asked for timing |

Lookups:

| Method | Returns |
|---|---|
| `decl(id)`, `ty(id)`, `overload_set(id)`, `file(id)` | The row, or `None` for an id out of range |
| `file_path(id) -> Option<PathBuf>` | The file's prefix joined with its relative path |
| `find(qualified_name) -> Option<&Decl>` | The first declaration whose `qualified_name` equals the argument |
| `selector(spelling)`, `instantiation(spelling)`, `constant(name)` | The result for any of the spellings the request used |
| `scope_chain(id) -> Vec<&Decl>` | The enclosing declarations, outermost first, the declaration itself last |
| `cpp_name(id) -> Option<CppName>` | The declaration's name with the kind of each scope |
| `canonical(id) -> Option<&Type>` | The canonical row of a type |

Helpers on `Decl`: `as_record()`, `as_function()`, `as_alias()`, `as_enum()`
return the entity when it has that kind. `included_for(reason)` says whether
`reason` is among the kept inclusion reasons.

## Tool, target and status

`ParseStatus`:

| Variant | Wire `status` | Meaning |
|---|---|---|
| `Ok` | `ok` | No error outside the request's own items |
| `Partial` | `partial` | Clang reported errors in the headers. The graph is what Clang recovered |

`ToolInfo` (wire `tool`, plus the top-level `protocol`):

| Field | Type | Meaning |
|---|---|---|
| `protocol` | `u32` | Protocol of the response |
| `version` | `String` | Extractor version, read from the workspace `Cargo.toml` at build time |
| `llvm_version` | `String` | `LLVM_VERSION_STRING` |
| `clang_version` | `String` | `clang::getClangFullVersion()` |
| `resource_dir` | `PathBuf` | Clang's builtin headers as the tool chose them. Empty in a refusal |

`Target`:

| Field | Type | Source in the extractor |
|---|---|---|
| `triple` | `String` | `TargetInfo::getTriple()` |
| `pointer_bits` | `u32` | `TargetInfo::getPointerWidth(LangAS::Default)` |
| `long_bits` | `u32` | Size of `long` |
| `wchar_bits` | `u32` | Size of `wchar_t` |
| `long_double_bits` | `u32` | Size of `long double` |
| `char_signed` | `Answer` | `LangOptions::CharIsSigned` |
| `cxx_abi` | `CxxAbi` | `itanium` or `microsoft` |
| `cplusplus` | `u32` | `__cplusplus`: 201103, 201402, 201703, 202002, 202302 or 202400 from the language options |
| `msvc_version` | `Option<u64>` | `LangOptions::MSCompatibilityVersion` when set, otherwise `None` |

`CxxAbi` has `Itanium` and `Microsoft`.

## Files and dependencies

`Files` has `prefixes: Vec<Prefix>` and `entries: Vec<FileEntry>`.
`Files::path(id)` joins an entry with its prefix.

`Prefix`: `kind: PrefixKind`, `path: PathBuf`.

`PrefixKind`:

| Variant | Wire | Candidate path |
|---|---|---|
| `WorkingDir` | `working_dir` | The request's working directory |
| `ResourceDir` | `resource_dir` | Clang's resource directory |
| `Sysroot` | `sysroot` | The sysroot, unless it is `/` |
| `IncludeDir` | `include_dir` | Each user include directory Clang's header search holds |

A file path takes the longest candidate that contains it. A prefix row exists
only once a file uses it.

`FileEntry`:

| Field | Type | Meaning |
|---|---|---|
| `prefix` | `Option<PrefixId>` | The prefix, or `None` for an absolute path no candidate contains |
| `path` | `String` | Relative to the prefix with `/` separators, or absolute without one. As Clang opened it: symlinks and letter case are not resolved |
| `origin` | `Origin` | Where the bytes came from |
| `system` | `bool` | Clang's file characteristic says system header |

`Origin`:

| Variant | Wire | Meaning |
|---|---|---|
| `Synthetic` | `synthetic` | The main file the extractor writes for the request, `__autocxx_request__.cpp` |
| `InMemory` | `in_memory` | The in-memory input or one of the request's `files` |
| `Disk` | `disk` | A file read from disk |

`DependencyMode` is what the request asks to learn:

| Variant | Wire | Contents |
|---|---|---|
| `None` | `none` | Nothing. `dependencies()` is `None`. Locations still name files |
| `Paths` (default) | `paths` | Every file read, once, in the order Clang first entered it |
| `IncludeEdges` | `include_edges` | Every `#include` that entered a file, with where it was written |

`Dependencies`:

| Variant | Wire | Contents |
|---|---|---|
| `Paths(Vec<FileId>)` | `{"mode":"paths","files":[…]}` | File ids |
| `IncludeEdges(Vec<IncludeEdge>)` | `{"mode":"include_edges","edges":[…]}` | One edge per entry of a file |

`Dependencies::files()` returns each file once, in first-entry order.

`IncludeEdge`: `file: FileId` and `included_from: Option<(FileId, u32)>`, the
including file and the line of the `#include`. On the wire that is
`{"file":F,"line":L}` or `null`. It is `None` for the header the request
named.

Rules:

- The synthetic request file is never in the dependency list.
- A header without an include guard that is included twice gives two edges.
- An include skipped by a guard or `#pragma once` gives no edge.
- A header that was looked for and not found leaves no entry. A
  `__has_include` that answered no is not tracked.

`Location`: `file: FileId`, `line: u32`, `col: u32`. On the wire it is
`loc`. Locations are expansion locations.

## Diagnostics

`Diagnostic`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `level` | `level` | `DiagnosticLevel` | `note`, `remark`, `warning`, `error` or `fatal` |
| `message` | `message` | `String` | Clang's formatted message |
| `location` | `loc` | `Option<Location>` | File location of the diagnostic |
| `phase` | `phase` | `Phase` | When it was emitted |
| `attribution` | `attribution` | `Option<Attribution>` | The request item it belongs to. `None` for the headers |

`Diagnostic::is_error()` is true for `Error` and `Fatal`.
`Diagnostic::render(&files)` gives `file:line:col: level: message`, with
`fatal error` as the level word for `Fatal`, or `level: message` without a
location.

`Phase`:

| Variant | Wire | Meaning |
|---|---|---|
| `Driver` | `driver` | While the compiler driver read the arguments |
| `Parse` | `parse` | While Clang parsed |
| `Extraction` | `extraction` | While the extractor ran Sema for the request |

`Attribution`:

| Variant | Wire | Meaning |
|---|---|---|
| `Instantiation(usize)` | `{"kind":"instantiation","index":N}` | The instantiation at index N |
| `Constant(usize)` | `{"kind":"constant","index":N}` | The constant at index N |
| `Decl(Option<DeclId>)` | `{"kind":"decl","decl":N\|null}` | Sema work for this declaration: implicit members, exception specifications or completing a specialization. `None` when the declaration is not in the final graph |

A diagnostic on a line of the synthetic file is attributed to the
instantiation or constant that line belongs to. Attributed errors do not make
the status `partial`.

## Selectors, instantiations, constants and macros

`SelectorResult`:

| Field | Type | Meaning |
|---|---|---|
| `selector` | `String` | The normalised name looked up |
| `spellings` | `Vec<String>` | Every requested spelling that normalised to it, sorted |
| `status` | `SelectorStatus` | `matched`, `unmatched` or `ambiguous` |
| `decls` | `Vec<DeclId>` | What lookup found. For `ambiguous` every candidate |
| `via` | `Vec<Via>` | One entry per result reached through a using-declaration |
| `reason` | `Option<String>` | Why it is unmatched |

`Via` has one variant, `UsingDeclaration(Option<Location>)`, on the wire
`{"kind":"using_declaration","loc":…}`.

`Instantiation`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `spelling` | `spelling` | `String` | The normalised spelling |
| `spellings` | `spellings` | `Vec<String>` | Requested spellings |
| `status` | `status` | `InstantiationStatus` | `complete` or `failed` |
| `reason` | `reason` | `Option<String>` | `the spelling did not name a type` or `the type is incomplete after instantiation` |
| `ty` | `type` | `Option<TypeId>` | The type it named |
| `decl` | `decl` | `Option<DeclId>` | The tag declaration of that type |

`Constant`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `name` | `name` | `String` | The normalised name |
| `spellings` | `spellings` | `Vec<String>` | Requested spellings |
| `status` | `status` | `ConstantStatus` | See below |
| `source` | `source` | `Option<ConstantSource>` | `macro` or `variable` |
| `value` | `value` | `Option<String>` | As Clang prints the evaluated value, `APValue::getAsString` |
| `ty` | `type` | `Option<TypeId>` | The unqualified type of the value |

`ConstantStatus`:

| Variant | Wire | When |
|---|---|---|
| `Evaluated` | `evaluated` | The macro or variable evaluated as an rvalue |
| `NotConstant` | `not_constant` | It exists but does not evaluate, or it is a macro with no usable expansion |
| `NotFound` | `not_found` | No macro and no variable with an initializer. A variable declared without an initializer, such as `extern const int W;`, is reported `not_found` |
| `FunctionLikeMacro` | `function_like_macro` | A function-like macro |

Values seen in a real run: `42` for `#define N 42`, `1.500000e+00` for a
`double`, `&"hi"[0]` for a string literal macro.

`Macro`: `name: String`, `function_like: Answer`, `tokens: String` (the
replacement tokens joined by one space) and `location: Option<Location>`
(wire `loc`). Builtin macros, macros of system headers and macros not defined
in a real file are left out. The list is sorted by name.

## Declarations

`Decl`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `id` | `id` | `DeclId` | Its row |
| `name` | `name` | `String` | `NamedDecl::getNameAsString`. Empty for a declaration with no name |
| `qualified_name` | `qualified_name` | `String` | `getQualifiedNameAsString`. Inline namespaces are left out by Clang's printer |
| `display_name` | `display_name` | `String` | Qualified name with template arguments, as Clang prints it in diagnostics |
| `usr` | `usr` | `Option<String>` | Clang's USR when it has one |
| `parent` | `parent` | `Option<DeclId>` | The enclosing declaration. `extern "C"` and `export` blocks are skipped. `None` at file scope |
| `location` | `loc` | `Option<Location>` | Where it is declared |
| `access` | `access` | `Access` | Its access |
| `implicit` | `implicit` | `Answer` | Clang declared it implicitly |
| `invalid` | `invalid` | `bool` | Clang marked it invalid. Its facts may be a recovered guess |
| `attributes` | `attrs` | `Vec<String>` | Attribute spellings, implicit ones left out |
| `comment` | `comment` | `Option<String>` | Raw text of the attached doc comment |
| `inclusion` | `included_because` | `Vec<Inclusion>` | The first reasons it was included for, at most four, without duplicates |
| `more_inclusions` | `more_reasons` | `u32` | How many further distinct reasons there were |
| `entity` | `entity` | `Entity` | What it is |

`Access`:

| Variant | Wire | Meaning |
|---|---|---|
| `Public` | `public` | |
| `Protected` | `protected` | |
| `Private` | `private` | |
| `None` | `none` | Not a class member, or a member reached through a base that makes it private |

`Inclusion`: `reason: Reason` and `from: Option<DeclId>`, the declaration whose
use caused it. `from` is `None` for a request item.

`Reason`:

| Variant | Wire | Added when |
|---|---|---|
| `Selected` | `selected` | A selector found it |
| `Member` | `member` | It is a method or a special member of a full record |
| `Parent` | `parent` | It encloses a declaration in the graph |
| `TypeUse` | `type_use` | A type names the record or enum |
| `AliasUse` | `alias_use` | A type names the typedef |
| `Template` | `template` | A specialization or alias template names its template |
| `TemplateArgument` | `template_argument` | A template argument names it |
| `Base` | `base` | It is a base of a full record |
| `Nested` | `nested` | It is a nested type or typedef of a full record, not private |
| `UsingMember` | `using_member` | A using-declaration in a full record names it |
| `InheritedMember` | `inherited_member` | A member some class has through a base |
| `InheritedFrom` | `inherited_from` | The class declaring such a member |
| `Overridden` | `overridden` | A method in the graph overrides it |
| `AliasTargetSelected` | `alias_target_selected` | A selected alias names this tag type |
| `Instantiated` | `instantiated` | A requested instantiation named it |
| `MemberPointerClass` | `member_pointer_class` | The class of a member pointer type |
| `ByValue` | `by_value` | Stored by value in a field, a base, a variable or a call |

`Entity`:

| Variant | Wire `kind` | Payload |
|---|---|---|
| `Namespace(Namespace)` | `namespace` | [Namespaces](#enums-aliases-namespaces-variables-and-class-templates) |
| `Record(Record)` | `record` | [Records](#records) |
| `Enum(Enum)` | `enum` | |
| `Alias(Alias)` | `alias` | |
| `Function(Function)` | `function` | [Functions](#functions) |
| `ClassTemplate(ClassTemplate)` | `class_template` | |
| `Variable(Variable)` | `variable` | |
| `Unsupported { clang_kind }` | `unsupported` | Any other declaration, by `Decl::getDeclKindName()`, for example a field selected as `S::a` |

## Records

`Record`:

| Field | Type | Meaning |
|---|---|---|
| `tag` | `Tag` | `struct`, `class` or `union` |
| `complete` | `Answer` | The definition is complete in Clang now |
| `redecls` | `u32` | Number of redeclarations |
| `detail` | `Detail` | `full` or `reference` |
| `required` | `Requirement` | What its uses need |
| `completion` | `Completion` | How it came to have, or not to have, that |
| `template` | `Option<Specialization>` | Set for a class template specialization |
| `layout` | `Option<Layout>` | Set when the definition is complete, valid and not dependent |
| `implicit_members_declared` | `bool` | The extractor had Sema declare every implicit member |
| `traits` | `RecordTraits` | ABI and type traits |
| `fields` | `Vec<Field>` | Non-static data members. Full and complete records only |
| `bases` | `Vec<Base>` | Direct bases. Full and complete C++ records only |
| `methods` | `Vec<DeclId>` | Methods, constructors, destructors and conversion functions declared in it |
| `nested` | `Vec<DeclId>` | Nested tag types and typedefs that are not private. Implicit tags are left out |
| `static_fields` | `Vec<StaticField>` | Static data members |
| `member_templates` | `Vec<String>` | Names of member function templates |
| `using_members` | `Vec<UsingMember>` | One entry per shadow of each using-declaration |
| `inherited` | `Vec<InheritedMember>` | Members it has through its bases. See [Inherited members](#inherited-members) |
| `special_members` | `Option<Box<SpecialMembers>>` | Given exactly when `implicit_members_declared` is true |

Wire renames: `Specialization::kind` is `specialization_kind`.

`Tag`: `Struct`, `Class`, `Union`.

`Detail`:

| Variant | Wire | Meaning |
|---|---|---|
| `Full` | `full` | Members, bases and traits |
| `Reference` | `reference` | A record from a system header that nothing selected: name, layout and traits only |

`Requirement`:

| Variant | Wire | Meaning |
|---|---|---|
| `Declaration` | `declaration` | Only pointers and references to it |
| `Layout` | `layout` | It is selected or something stores it by value |

`required` is kept apart from `detail`: needing a layout does not expose
members.

`Completion`:

| Variant | Wire | Meaning |
|---|---|---|
| `NotNeeded` | `not_needed` | `required` is `declaration` and the extractor did not complete it |
| `AlreadyComplete` | `already_complete` | A layout was needed and the definition was already there |
| `Completed` | `completed` | The extractor had Sema instantiate the specialization |
| `Failed` | `failed` | Instantiating it raised an error. The error is attributed to this declaration only |
| `Unavailable` | `unavailable` | A layout is needed and there is no definition to complete it from |

`Layout`: `size: u64`, `align: u64` and `data_size: u64` (size without tail
padding), all in bytes.

`RecordTraits` (wire `traits`):

| Field | Wire | Clang source |
|---|---|---|
| `is_abstract` | `abstract` | `CXXRecordDecl::isAbstract` |
| `polymorphic` | `polymorphic` | `isPolymorphic` |
| `trivially_copyable` | `trivially_copyable` | `isTriviallyCopyable` |
| `standard_layout` | `standard_layout` | `isStandardLayout` |
| `aggregate` | `aggregate` | `isAggregate` |
| `is_final` | `final` | `hasAttr<FinalAttr>` |
| `passed_in_registers` | `passed_in_registers` | `canPassInRegisters` |

Every trait is `Unresolved` when the record has no usable definition or is no
C++ record.

`TypeUse` is a type as written at one use. On the wire it is flattened into
its holder as `type`, `spelling` and `invalid`.

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `ty` | `type` | `TypeId` | The type row |
| `spelling` | `spelling` | `String` | `QualType::getAsString` with tag keywords suppressed |
| `invalid` | `invalid` | `bool` | The holding declaration is invalid or the type contains errors |

`Field`:

| Field | Type | Meaning |
|---|---|---|
| `name` | `String` | Empty for an anonymous member |
| `ty` | `TypeUse` | Flattened on the wire |
| `access` | `Access` | |
| `offset_bits` | `Option<u64>` | From the record layout. `None` without a layout |
| `bit_width` | `Option<u32>` | For a bitfield of a valid declaration |
| `mutable` | `Answer` | |

`Base`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `ty` | `type` | `TypeId` | As written |
| `decl` | `decl` | `Option<DeclId>` | The base class, when the type names one |
| `access` | `access` | `Access` | The base specifier's access |
| `is_virtual` | `virtual` | `Answer` | |
| `offset` | `offset` | `Option<u64>` | In bytes. Virtual base offset for a virtual base |

`StaticField`: `name`, `ty: TypeUse` (flattened), `access`.

`UsingMember`: `name`, `access` (the using-declaration's) and `target: DeclId`
(the shadowed declaration).

`Specialization`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `template` | `template` | `DeclId` | The class template |
| `args` | `args` | `Vec<TemplateArg>` | Arguments, packs expanded in place |
| `defaults` | `defaults` | `usize` | Trailing arguments equal to their parameter's default |
| `kind` | `specialization_kind` | `SpecializationKind` | |

`SpecializationKind`: `Undeclared`, `ImplicitInstantiation`,
`ExplicitSpecialization`, `ExplicitInstantiationDeclaration`,
`ExplicitInstantiationDefinition`. Wire names are the snake case forms.

## Special member slots

The extractor calls `Sema::ForceDeclarationOfImplicitMembers` on a record when
four things hold: the record is full, it is complete, it is a C++ record and
it is neither dependent nor invalid. That same condition sets
`implicit_members_declared` and fills `special_members`.

`SpecialMembers` has six slots: `default_constructor`, `copy_constructor`,
`move_constructor`, `copy_assignment`, `move_assignment` and `destructor`.

`SpecialSlot`:

| Field | Type | Meaning |
|---|---|---|
| `declared` | `SlotDeclared` | Who declared the slot's members |
| `deleted` | `Answer` | Every declaration in the slot is deleted. `No` when there is none |
| `decls` | `Vec<DeclId>` | The declarations, also listed in `methods` |

`SlotDeclared`:

| Variant | Wire | Meaning |
|---|---|---|
| `User` | `user` | At least one is user-declared, defaulted or deleted ones included |
| `Implicit` | `implicit` | Only implicit declarations |
| `NotDeclared` | `not_declared` | None. The class has no such member |

A constructor belongs to a slot by `isDefaultConstructor`,
`isCopyConstructor` or `isMoveConstructor`. Assignment operators by
`isCopyAssignmentOperator` and `isMoveAssignmentOperator`. A class can have
several copy constructors, for example `C(C&)` and `C(const C&)`. All of them
are in `decls`.

## Inherited members

`Record::inherited` lists every member a full record has through its bases,
as Clang's qualified lookup into the class sees it. Members are referenced,
never copied.

`InheritedMember`:

| Field | Type | Meaning |
|---|---|---|
| `name` | `String` | The member's name |
| `member` | `MemberRef` | Where the graph holds it |
| `declaring_class` | `DeclId` | The class that declares it. Always a full record row |
| `access` | `Access` | The access it has when named through this class |
| `path` | `InheritancePath` | How it is reached |
| `using_in` | `Option<DeclId>` | The class whose using-declaration names it |
| `state` | `InheritedState` | What lookup makes of it |

`MemberRef`:

| Variant | Wire | Meaning |
|---|---|---|
| `Field(usize)` | `{"kind":"field","index":N}` | Position in the declaring class's `fields` |
| `StaticField(usize)` | `{"kind":"static_field","index":N}` | Position in its `static_fields` |
| `Enumerator { decl, index }` | `{"kind":"enumerator","enum":D,"index":N}` | Position in an enum's `enumerators` |
| `Decl(DeclId)` | `{"kind":"decl","decl":D}` | A declaration with its own row: a function, a type, a template |

`InheritancePath`:

| Variant | Wire | Meaning |
|---|---|---|
| `DirectBase` | `direct_base` | Some base path to the declaring class has length one |
| `IndirectBase` | `indirect_base` | Only through a base of a base |
| `UsingDeclaration` | `using_declaration` | Named by a using-declaration, in this class or in a base, inheriting constructors included |

`InheritedState`:

| Variant | Wire | Meaning |
|---|---|---|
| `Visible` | `visible` | Lookup finds it |
| `Hidden` | `hidden` | Lookup finds another declaration first. For an inheriting constructor: a copy or move constructor with one parameter, or one a constructor of this class hides |
| `Ambiguous` | `ambiguous` | Lookup finds it among declarations from different subobjects |

How the list is built:

1. Every base class is visited once, depth first in base order.
2. Candidates are this class's own using-declaration shadows, then every
   named member of every base. Constructors, destructors, using-declarations,
   using-directives, constructor shadows, class template specializations and
   injected class names are left out. The enumerators of an unscoped enum are
   candidates too.
3. For each candidate name the extractor runs
   `Sema::LookupQualifiedName` with `LookupMemberName` into the class, with
   diagnostics suppressed.
4. The state is `hidden` when lookup did not find the candidate, `ambiguous`
   when lookup was ambiguous and `visible` otherwise.
5. The access is `CXXRecordDecl::MergeAccess(path access, member access)`,
   taking the most open result over every base path. A private member of a
   base, or a member reached through a private base, gives `none`.
6. For a using-declaration in this class, the access is the
   using-declaration's own.
7. Inheriting constructors come from each using-declaration that names a
   constructor. Every constructor of the base is listed. Each keeps its own
   access: the using-declaration's access does not apply.

## Enums, aliases, namespaces, variables and class templates

`Enum`:

| Field | Type | Meaning |
|---|---|---|
| `scoped` | `Answer` | `enum class` or `enum struct` |
| `complete` | `Answer` | `EnumDecl::isComplete` |
| `underlying` | `Option<TypeId>` | `getIntegerType`, `None` when Clang has none |
| `enumerators` | `Vec<Enumerator>` | In declaration order |

`Enumerator`: `name: String` and `value: String`, decimal and signed when the
enum's type is.

`Alias`:

| Field | Type | Meaning |
|---|---|---|
| `keyword` | `AliasKeyword` | `typedef` or `using` |
| `target` | `TypeId` | The type as written |
| `canonical` | `TypeId` | Its canonical type |

A selected alias whose target is a tag type pulls that type in as full with
the reason `alias_target_selected`.

`Namespace`: `is_inline: Answer` (wire `inline`) and `anonymous: Answer`.

`Variable`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `ty` | `type` | `TypeUse` | The variable's type |
| `constexpr` | `constexpr` | `Answer` | |
| `value` | `value` | `Option<String>` | The initializer evaluated as an rvalue, when it evaluates |

`ClassTemplate` (wire `template_params`): `params: Vec<TemplateParam>`.

`TemplateParam`: `kind: TemplateParamKind` (`type`, `value` or `template`),
`name: String` and `pack: Answer`.

## Functions

`Function`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `role` | `role` | `FunctionRole` | `free`, `method`, `constructor`, `destructor` or `conversion` |
| `overload_set` | `overload_set` | `OverloadSetId` | Its set, by parent scope and name |
| `ret` | `return` | `TypeUse` | Return type. Constructors and destructors return `void` |
| `params` | `params` | `Vec<Param>` | |
| `variadic` | `variadic` | `Answer` | C variadic |
| `deleted` | `deleted` | `Answer` | `FunctionDecl::isDeleted`: explicitly or implicitly deleted |
| `defaulted` | `defaulted` | `Answer` | `isDefaulted`: implicit members count |
| `explicitly_defaulted` | `explicitly_defaulted` | `Answer` | Written `= default` |
| `constexpr` | `constexpr` | `Answer` | |
| `consteval` | `consteval` | `Answer` | |
| `inline` | `inline` | `Answer` | `isInlined` |
| `template_pattern` | `template_pattern` | `Answer` | The pattern of a function template |
| `exception` | `exception` | `ExceptionSpec` | See below |
| `template_args` | `template_args` | `Option<Vec<TemplateArg>>` | Arguments of a function template specialization |
| `template_defaults` | `template_defaults` | `usize` | Trailing template arguments equal to their default |
| `method` | `method` | `Option<Method>` | Set for a C++ method |

The facts are read from the definition when there is one, otherwise from the
most recent declaration.

`Param`: `name: String` (empty when unnamed), `ty: TypeUse` (flattened) and
`has_default: Answer`.

`Method` (wire renames: `const`, `volatile`, `static`, `virtual`):

| Field | Type | Meaning |
|---|---|---|
| `is_const` | `Answer` | |
| `is_volatile` | `Answer` | |
| `ref_qualifier` | `RefQualifier` | `none`, `lvalue` or `rvalue` |
| `is_static` | `Answer` | |
| `is_virtual` | `Answer` | |
| `pure` | `Answer` | Pure virtual |
| `trivial` | `Answer` | `isTrivial`. `Unresolved` inside a dependent class |
| `explicit` | `Answer` | An explicit constructor or conversion function |
| `special` | `Option<SpecialMember>` | Which special member it is |
| `overrides` | `Vec<DeclId>` | `overridden_methods()` |

`SpecialMember`: `DefaultConstructor`, `CopyConstructor`, `MoveConstructor`,
`CopyAssignment`, `MoveAssignment`, `Destructor`.

`RefQualifier`: `None`, `Lvalue`, `Rvalue`.

## Exception specifications

`ExceptionSpec`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `state` | `state` | `ExceptionState` | Whether the answer is settled |
| `noexcept` | `noexcept` | `Answer` | `canThrow() == CT_Cannot`. `Unresolved` for unevaluated, uninstantiated, unparsed or dependent specifications |
| `kind` | `spec` | `ExceptionSpecKind` | The specification as written, after any resolution |
| `resolved_by_sema` | `resolved_by_sema` | `bool` | The extractor had Sema resolve it |

`ExceptionState`:

| Variant | Wire | When |
|---|---|---|
| `Evaluated` | `evaluated` | Any other specification type |
| `Unevaluated` | `unevaluated` | `EST_Unevaluated`, `EST_Uninstantiated` or `EST_Unparsed` after Sema was given its chance. Also a function with no prototype |
| `Dependent` | `dependent` | `EST_DependentNoexcept` or a dependent function type |

`ExceptionSpecKind`, with Clang's `ExceptionSpecificationType`:

| Variant | Wire | Clang |
|---|---|---|
| `None` | `none` | `EST_None` |
| `Throw` | `throw` | `EST_DynamicNone`, `throw()` |
| `Dynamic` | `dynamic` | `EST_Dynamic`, `throw(T)` |
| `MsAny` | `ms_any` | `EST_MSAny`, `throw(...)` |
| `NothrowAttribute` | `nothrow_attribute` | `EST_NoThrow`, `__attribute__((nothrow))` |
| `Noexcept` | `noexcept` | `EST_BasicNoexcept` |
| `NoexceptDependent` | `noexcept_dependent` | `EST_DependentNoexcept` |
| `NoexceptFalse` | `noexcept_false` | `EST_NoexceptFalse` |
| `NoexceptTrue` | `noexcept_true` | `EST_NoexceptTrue` |
| `Implicit` | `implicit` | `EST_Unevaluated` |
| `Uninstantiated` | `uninstantiated` | `EST_Uninstantiated` |
| `Unparsed` | `unparsed` | `EST_Unparsed` |

When the declaration is full and its specification is `EST_Unevaluated` or
`EST_Uninstantiated`, the extractor calls `Sema::ResolveExceptionSpec` once.
On success the resolved prototype is read and `resolved_by_sema` is true. In
the brief fixture every implicit member came out `evaluated`,
`noexcept=yes`, `spec=noexcept` and `resolved_by_sema`.

## Types

`Type`:

| Field | Type | Meaning |
|---|---|---|
| `id` | `TypeId` | Its row |
| `spelling` | `String` | Fully qualified, typedef names kept, from `TypeName::getFullyQualifiedName`. For a type that contains errors, `getAsString`. For reading, not for matching |
| `canonical` | `TypeId` | Its canonical row. Itself when already canonical |
| `cv` | `Cv` | Qualifiers of this level only |
| `shape` | `Shape` | What this level is |

`Cv` (wire `const`, `volatile`, `restrict`, `address_space`):
`is_const: bool`, `is_volatile: bool`, `is_restrict: bool` and
`address_space: Option<u32>`, the target address space when one is set.

`Shape`:

| Variant | Wire `kind` | Wire fields | Meaning |
|---|---|---|---|
| `Builtin { builtin, size_bits }` | `builtin` | `builtin`, `size_bits` | A fundamental type. `size_bits` is `None` for `void`, dependent and placeholder types |
| `Named(NamedType)` | `named` | `decl`, `args`, `defaults`, `aliased` | A class, enum, typedef or alias template specialization by its declaration |
| `Pointer(TypeId)` | `pointer` | `pointee` | |
| `LvalueReference(TypeId)` | `lvalue_reference` | `pointee` | Pointee as written |
| `RvalueReference(TypeId)` | `rvalue_reference` | `pointee` | Pointee as written |
| `MemberPointer { pointee, class }` | `member_pointer` | `pointee`, `class` | `class` is the record, `None` when Clang has none |
| `Array { element, size }` | `array` | `element`, `size` | `size` is `None` for an unknown bound |
| `Function(Box<FunctionType>)` | `function` | See below | A function prototype |
| `Extension { kind, of }` | `extension` | `extension`, `of` | `_Complex` or `_Atomic` |
| `Dependent(String)` | `dependent` | `clang_class` | Depends on a template parameter. Named by Clang's type class |
| `Unsupported(String)` | `unsupported` | `clang_class` | A type the protocol does not model. Named by Clang's type class, or by the builtin's name for an unlisted builtin |

`Builtin`, with the wire names: `void`, `bool`, `char` (both signednesses of
plain `char`), `signed_char`, `unsigned_char`, `w_char`, `char8`, `char16`,
`char32`, `short`, `unsigned_short`, `int`, `unsigned_int`, `long`,
`unsigned_long`, `long_long`, `unsigned_long_long`, `int128`,
`unsigned_int128`, `float`, `double`, `long_double`, `float16`, `float128`,
`half`, `b_float16` and `null_ptr` (`std::nullptr_t`).

`Extension`: `Complex`, `Atomic`.

`NamedType`:

| Field | Type | Meaning |
|---|---|---|
| `decl` | `DeclId` | The declaration. For an alias template specialization, the alias template |
| `args` | `Option<Vec<TemplateArg>>` | `None` for a name that is no specialization |
| `defaults` | `usize` | Trailing arguments equal to their parameter's default after substitution, by Clang's own test `isSubstitutedDefaultArgument`. A written name counts only what was written. Zero once the list reaches a parameter pack |
| `aliased` | `Option<TypeId>` | For an alias template's specialization, the type it stands for |

`FunctionType`:

| Field | Wire | Type | Meaning |
|---|---|---|---|
| `ret` | `return` | `TypeId` | |
| `params` | `params` | `Vec<TypeId>` | |
| `variadic` | `variadic` | `bool` | |
| `object_cv` | `object_cv` | `Cv` | Qualifiers of the object a member function is called on |
| `ref_qualifier` | `ref_qualifier` | `RefQualifier` | |
| `exception` | `exception_spec` | `ExceptionSpecKind` | As written |
| `noexcept` | `noexcept` | `Answer` | As in `ExceptionSpec::noexcept` |
| `calling_convention` | `calling_convention` | `String` | `FunctionType::getNameForCallConv`, such as `cdecl` |

### Sugar that collapses

A type is first stripped of sugar that carries no fact the graph needs. The
qualifiers of each stripped level are kept.

| Clang type | Becomes |
|---|---|
| `ElaboratedType` (LLVM 21), non-canonical `TagType` (LLVM 22) | The named type |
| `ParenType` | Inner type |
| `AttributedType` | Modified type |
| `MacroQualifiedType` | Underlying type |
| `SubstTemplateTypeParmType` | Replacement type |
| `UsingType` | Desugared type |
| `DecltypeType`, not dependent | Desugared type |
| `AutoType` for which `isDeduced()` is true | Deduced type |
| `AdjustedType` | Original type |

`TypedefType`, `RecordType`, `EnumType` and non-dependent
`TemplateSpecializationType` stay and become `named`. A `TypedefType` row is
`named` by the typedef with its `canonical` pointing at the target.

`AutoType::isDeduced()` is also true for an `auto` that is deduced as
dependent. Its deduced type is then null. This is the crash described in
[results.md](results.md#extractor-crash-deduced-auto-in-a-function-template).

### Row deduplication

1. Rows are keyed by Clang's type pointer.
2. A sugared type whose spelling, shape and qualifiers equal its canonical
   row's maps to that row.
3. Otherwise rows are deduplicated by a signature of spelling, canonical row,
   qualifiers and shape.

## Template arguments

`TemplateArg`:

| Variant | Wire `kind` | Wire fields | Meaning |
|---|---|---|---|
| `Type(TypeId)` | `type` | `type` | |
| `Integral { value: i128, ty }` | `integral` | `value` (decimal string), `type` | A value of an integral or enumeration type |
| `NullPtr(TypeId)` | `null_ptr` | `type` | |
| `Declaration { decl, address }` | `declaration` | `decl`, `address` | An entity for a reference parameter. `address` is true for a pointer parameter |
| `Template { name, decl }` | `template` | `name`, `decl` | A template template argument. `decl` is `None` when the name is no template declaration |
| `Opaque(String)` | `opaque` | `spelling` | An expression, a structural value or a null argument, as Clang printed it |

A parameter pack contributes its elements in place.

## Names and scopes

`ScopeKind`: `Namespace`, `Class`, `AnonymousNamespace`.

`Scope`: `kind: ScopeKind` and `name: String`. An anonymous namespace has the
name `(anonymous namespace)`.

`CppName`: `scopes: Vec<Scope>` (outermost first) and `item: String`.
`CppName::written()` joins them with `::` and no leading `::`.
`TranslationUnit::cpp_name(id)` builds one from `scope_chain(id)`. Transparent
scopes such as `extern "C"` blocks are not in the graph.

## Overload sets and Sema work

`OverloadSet`:

| Field | Type | Meaning |
|---|---|---|
| `id` | `OverloadSetId` | Its row |
| `scope` | `Option<DeclId>` | The enclosing declaration. `None` at file scope |
| `name` | `String` | The function name |
| `members` | `Vec<DeclId>` | Every function of that name in that scope that the graph holds |

The set holds only functions that are in the graph. It is not the set of all
overloads in the header.

`SemaWork` (wire `sema`):

| Field | Type | Meaning |
|---|---|---|
| `forced_implicit_members` | `u64` | Records whose implicit members were declared |
| `resolved_exception_specs` | `u64` | Exception specifications Sema resolved |
| `completed_specializations` | `u64` | Specializations completed because a use needed their layout |
| `passes` | `u64` | Walks of the request. See [extractor.md](extractor.md#passes-and-the-settled-state) |

`Timing`: `parse`, `extract`, `serialize`, `total`, all `Duration`. The
extractor reports them in microseconds on stderr. See
[protocol.md](protocol.md#timing).

## Invalid marking and partial status

A declaration is in `invalid_decls` when any of these holds:

- Clang marked it invalid.
- One of its type uses is invalid: the holding declaration is invalid or the
  type contains errors.
- An error was attributed to Sema work for it.

The status is `partial` when at least one error is not attributed to a
request item. Errors on the synthetic lines of instantiations and constants
and errors of Sema work for a declaration leave the status `ok`.

The brief asked that a `partial` graph be bound only where no referenced type
is invalid, transitively. The graph gives the input for that rule. Nothing in
this branch applies it.

## Determinism

- Identical requests give byte-identical responses. Two runs on the same
  input compared equal with `cmp`.
- Selector, instantiation and constant lists are grouped by normalised name
  and walked in byte order. A request with the same names in another order
  and with other spellings gave an identical graph. Only the echoed
  `spellings` differed.
- Request `files` are sorted by name.
- Macros are sorted by name before their locations assign file ids.
- The JSON writer prints object keys sorted.
- Timing is the only non-deterministic output. It travels on stderr.

Whether output stays identical across LLVM versions or hosts is not known.

## The text dump

`TranslationUnit::dump()` returns the graph as deterministic text, one block
per declaration. `Dump<'a>(pub &'a TranslationUnit)` implements `Display`
with the same output. The format is defined by
[`clang/src/dump.rs`](../src/dump.rs).

The following is a real excerpt from
[`clang/tests/snapshots/acceptance__brief.snap`](../tests/snapshots/acceptance__brief.snap).
It is the dump for [`clang/tests/fixtures/brief.hpp`](../tests/fixtures/brief.hpp),
which declares:

```cpp
using Id = unsigned;

struct A {
    Id f(int x = 1) const & noexcept;
    Id f(int) && = delete;
};
```

The dump, with notes after `<-`. The notes are not part of the output.

```text
status ok                                             <- ParseStatus
target x86_64-unknown-linux-gnu pointer=64 long=64 wchar=32 long_double=128 char_signed=yes abi=itanium cplusplus=201703
selector A matched [#0]                               <- SelectorResult, matched decls
selector Id matched [#1]
file f0 <working_dir>/brief.hpp disk                  <- FileEntry: <prefix kind>/path, origin
dependencies paths [f0]                               <- Dependencies::Paths

decl #0 record `A`                                    <- id, entity kind, display_name
  name A
  usr c:@S@A
  at <working_dir>/brief.hpp:13:8                     <- location
  parent - access=none implicit=no invalid=no
  because selected; type_use from #5; type_use from #6   <- inclusion reasons
  struct complete=yes redecls=1 detail=full required=layout completion=already_complete
  layout size=1 align=1 data_size=1
  traits abstract=no polymorphic=no trivially_copyable=yes standard_layout=yes aggregate=yes final=no passed_in_registers=yes
  implicit members declared                           <- implicit_members_declared
  method #2
  ...
  method #9
  special default_constructor implicit deleted=no [#4]   <- SpecialSlot
  special copy_constructor implicit deleted=no [#5]
  special move_constructor implicit deleted=no [#7]
  special copy_assignment implicit deleted=no [#6]
  special move_assignment implicit deleted=no [#8]
  special destructor implicit deleted=no [#9]

decl #1 alias `Id`
  name Id
  usr c:@Id
  at <working_dir>/brief.hpp:11:7
  parent - access=none implicit=no invalid=no
  because selected; alias_use from #2
  using target=t0 canonical=t0                        <- AliasKeyword, target, canonical

decl #2 function `A::f`
  name A::f
  usr c:@S@A@F@f#I#1&
  at <working_dir>/brief.hpp:14:8
  parent #0 access=public implicit=no invalid=no
  because member from #0
  method overload_set=s0 variadic=no deleted=no defaulted=no explicitly_defaulted=no constexpr=no consteval=no inline=no template_pattern=no
  returns t1 `Id`                                     <- TypeUse: row and spelling
  param x t2 `int` default=yes
  exception evaluated noexcept=yes spec=noexcept      <- ExceptionSpec
  method const=yes volatile=no ref=lvalue static=no virtual=no pure=no trivial=no explicit=no special=- overrides=[]

decl #3 function `A::f`
  ...
  param _ t2 `int` default=no                         <- an unnamed parameter prints as _
  exception evaluated noexcept=no spec=none
  method const=no volatile=no ref=rvalue static=no virtual=no pure=no trivial=no explicit=no special=- overrides=[]

decl #4 function `A::A`
  ...
  parent #0 access=public implicit=yes invalid=no
  constructor overload_set=s1 variadic=no deleted=no defaulted=yes explicitly_defaulted=no constexpr=yes consteval=no inline=yes template_pattern=no
  returns t3 `void`
  exception evaluated noexcept=yes spec=noexcept resolved_by_sema
  method const=no volatile=no ref=none static=no virtual=no pure=no trivial=yes explicit=no special=default_constructor overrides=[]
...
type t0 builtin unsigned_int 32 bits; `unsigned int`  <- Type rows: id, cv, shape, spelling
type t1 named #1; canonical t0; `Id`                  <- sugar row pointing at its canonical row
type t2 builtin int 32 bits; `int`
type t3 builtin void; `void`
type t4 const named #0; `const A`
type t5 lvalue reference to t4; `const A &`
type t6 named #0; `A`
type t7 lvalue reference to t6; `A &`
type t8 rvalue reference to t6; `A &&`

overload set s0 f in #0 [#2, #3]                      <- OverloadSet
overload set s1 A in #0 [#4, #5, #7]
overload set s2 operator= in #0 [#6, #8]
overload set s3 ~A in #0 [#9]
invalid decls []
sema forced_implicit_members=1 resolved_exception_specs=6 completed_specializations=0 passes=2
```

Notes on the format:

- A file with a prefix prints as `<prefix kind>/relative path`, so the dump
  does not depend on the machine.
- `msvc_version` is not printed on the target line.
- `#N` is a declaration id, `tN` a type id, `sN` an overload set id and `fN`
  a file id.
- `because` lists the kept reasons and `(+N more)` when more were dropped.
- `passes=2` in the last line: the first pass declared the implicit members
  and resolved their specifications. The second changed nothing and was
  reported.

## Where each C++ construct lands

| C++ construct | Where in IR-1 |
|---|---|
| Namespace, inline namespace, anonymous namespace | `Entity::Namespace` with `is_inline` and `anonymous` |
| Class, struct, union | `Entity::Record`, `Record::tag` |
| Forward declaration only | `Entity::Record` with `complete = No`, `layout = None` |
| Class template | `Entity::ClassTemplate` with `params` |
| Class template specialization | `Entity::Record` with `template: Some(Specialization)` |
| Data member | `Record::fields` |
| Bitfield | `Field::bit_width` and `Field::offset_bits` |
| `mutable` member | `Field::mutable` |
| Static data member | `Record::static_fields` |
| Base class, virtual base | `Record::bases`, `Base::is_virtual`, `Base::offset` |
| Size, alignment, data size | `Record::layout` |
| Abstract, polymorphic, final, trivially copyable, standard layout, aggregate, passed in registers | `Record::traits` |
| Implicit special members | `Record::special_members` and the implicit `Function` rows in `methods` |
| Member reached through a base | `Record::inherited` |
| Using-declaration in a class | `Record::using_members` and `inherited` entries with path `using_declaration` |
| Inheriting constructor | `inherited` entries with path `using_declaration` and a constructor `member` |
| Nested type or typedef | `Record::nested` |
| Member function template | `Record::member_templates`, by name only |
| Free function | `Entity::Function` with role `free` |
| Method, constructor, destructor, conversion function | `Entity::Function` with role and `Function::method` |
| Overloads | `OverloadSet` |
| `const`, `volatile`, `&`, `&&` on a method | `Method::is_const`, `is_volatile`, `ref_qualifier` |
| `virtual`, pure virtual, `override` | `Method::is_virtual`, `pure`, `overrides` |
| `explicit` | `Method::explicit` |
| `= delete`, `= default` | `Function::deleted`, `explicitly_defaulted` |
| `constexpr`, `consteval`, `inline` | `Function::constexpr`, `consteval`, `inline` |
| Default argument | `Param::has_default` |
| C variadic function | `Function::variadic` |
| `noexcept`, `throw()`, implicit specification | `Function::exception` |
| Function template | `Function::template_pattern` for its pattern |
| Function template specialization | `Function::template_args` |
| Enum, scoped enum, underlying type | `Entity::Enum` |
| Typedef, alias declaration | `Entity::Alias` with `keyword` |
| Alias template specialization in a type | `Shape::Named` with `aliased` |
| Variable, `constexpr` variable | `Entity::Variable` with `value` |
| Pointer, reference, array | `Shape::Pointer`, `LvalueReference`, `RvalueReference`, `Array` |
| Function pointer type, calling convention | `Shape::Pointer` to `Shape::Function`, `FunctionType::calling_convention` |
| Member pointer | `Shape::MemberPointer` |
| `const`, `volatile`, `restrict`, address space | `Type::cv` per level |
| `_Complex`, `_Atomic` | `Shape::Extension` |
| Template argument | `TemplateArg` in `NamedType::args` and `Specialization::args` |
| Defaulted trailing template arguments | `NamedType::defaults`, `Specialization::defaults` |
| Dependent type | `Shape::Dependent` |
| Object-like and function-like macro | `TranslationUnit::macros` |
| Macro or variable value | `TranslationUnit::constants` |
| Doc comment | `Decl::comment` |
| Attribute | `Decl::attributes`, by spelling |
| `#include` structure | `Dependencies::IncludeEdges` |
| Target widths and ABI | `TranslationUnit::target` |
| Compiler errors and warnings | `TranslationUnit::diagnostics` |
| Field, friend, using-directive, static assertion and other declarations | `Entity::Unsupported` when something reaches them |
| Plain `//` comment, unknown attribute as written, bitfield storage unit | Not in IR-1 |
