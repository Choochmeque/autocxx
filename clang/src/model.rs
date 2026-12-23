// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! IR-1: the header facts of one translation unit as a graph of
//! declarations and types.
//!
//! Every id in it was checked against its table before the graph was handed
//! out. Ids are local to one [`TranslationUnit`]: an id from another one may
//! name nothing, which is why lookups return `Option`.
//!
//! Types are structured the way the engine's `CppType` is: one row per level,
//! each with the qualifiers of that level and what the level is. A class,
//! enum or typedef is [`Shape::Named`] by its declaration, so a name is never
//! only text. The spelling Clang wrote is kept beside the structure.
//!
//! This is an internal representation. It is versioned by [`crate::PROTOCOL`]
//! and may change in any release.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub(crate) u32);

        impl $name {
            /// Position of the row in its table.
            #[must_use]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(
    /// A row of [`TranslationUnit::decls`].
    DeclId
);
id_type!(
    /// A row of [`TranslationUnit::types`].
    TypeId
);
id_type!(
    /// A row of [`Files::entries`].
    FileId
);
id_type!(
    /// A row of [`Files::prefixes`].
    PrefixId
);
id_type!(
    /// A row of [`TranslationUnit::overload_sets`].
    OverloadSetId
);

/// The answer to a yes-or-no fact. Clang cannot always settle one, for
/// instance the exception specification of a member of a dependent class,
/// and an unsettled fact is never reported as `No`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Answer {
    Yes,
    No,
    Unresolved,
}

impl Answer {
    /// The answer as a `bool`, `None` when unresolved.
    #[must_use]
    pub const fn known(self) -> Option<bool> {
        match self {
            Self::Yes => Some(true),
            Self::No => Some(false),
            Self::Unresolved => None,
        }
    }

    #[must_use]
    pub const fn is_yes(self) -> bool {
        matches!(self, Self::Yes)
    }

    #[must_use]
    pub const fn is_no(self) -> bool {
        matches!(self, Self::No)
    }
}

/// Whether the parse was clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStatus {
    Ok,
    /// Clang reported errors in the headers. The graph is what Clang
    /// recovered; [`TranslationUnit::invalid_decls`] names what not to trust.
    Partial,
}

/// The extractor that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToolInfo {
    pub protocol: u32,
    pub version: String,
    pub llvm_version: String,
    pub clang_version: String,
    /// Clang's builtin headers, as the tool chose them.
    pub resource_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CxxAbi {
    Itanium,
    Microsoft,
}

/// Facts of the target the headers were parsed for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Target {
    pub triple: String,
    pub pointer_bits: u32,
    pub long_bits: u32,
    pub wchar_bits: u32,
    pub long_double_bits: u32,
    pub char_signed: Answer,
    pub cxx_abi: CxxAbi,
    /// The value of `__cplusplus`.
    pub cplusplus: u32,
    /// `_MSC_VER` times 100000 plus the build, for Microsoft targets.
    pub msvc_version: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefixKind {
    WorkingDir,
    ResourceDir,
    Sysroot,
    IncludeDir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Prefix {
    pub kind: PrefixKind,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The main file the extractor writes for the request.
    Synthetic,
    /// A file the request supplied in memory.
    InMemory,
    Disk,
}

/// One file a location or the dependency list names.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileEntry {
    pub prefix: Option<PrefixId>,
    /// Relative to the prefix with `/` separators, or absolute without one.
    /// As Clang opened it: symlinks and letter case are not resolved.
    pub path: String,
    pub origin: Origin,
    pub system: bool,
}

/// The file table: prefixes shared by many paths, then the files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Files {
    pub prefixes: Vec<Prefix>,
    pub entries: Vec<FileEntry>,
}

impl Files {
    /// The file's path: its prefix joined with the rest.
    #[must_use]
    pub fn path(&self, id: FileId) -> Option<PathBuf> {
        let entry = self.entries.get(id.index())?;
        let Some(prefix) = entry.prefix else {
            return Some(PathBuf::from(&entry.path));
        };
        let base = &self.prefixes.get(prefix.index())?.path;
        Some(
            entry
                .path
                .split('/')
                .fold(base.clone(), |p, part| p.join(part)),
        )
    }
}

/// What the request asked to learn about the files the parse read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DependencyMode {
    /// Nothing: another system tracks the inputs. Locations still name files.
    None,
    /// Every file read, once: what a build needs to know when to run again.
    #[default]
    Paths,
    /// Every `#include` that entered a file, with where it was written. A
    /// header without an include guard that is included twice gives two
    /// edges; an include skipped by a guard or `#pragma once` gives none.
    IncludeEdges,
}

/// One file entered by an `#include`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IncludeEdge {
    pub file: FileId,
    /// The including file and the line of the `#include`. `None` for the
    /// header the request named.
    pub included_from: Option<(FileId, u32)>,
}

/// The dependency list. The extractor's own request file is never in it.
///
/// A header that was looked for and not found leaves no entry: a
/// `__has_include` that answered no is not tracked. Clang's own dependency
/// output has the same limit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dependencies {
    Paths(Vec<FileId>),
    IncludeEdges(Vec<IncludeEdge>),
}

impl Dependencies {
    /// Every file in the list once, in the order Clang first entered them.
    #[must_use]
    pub fn files(&self) -> Vec<FileId> {
        match self {
            Self::Paths(files) => files.clone(),
            Self::IncludeEdges(edges) => {
                let mut seen = std::collections::BTreeSet::new();
                edges
                    .iter()
                    .map(|e| e.file)
                    .filter(|f| seen.insert(*f))
                    .collect()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Location {
    pub file: FileId,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticLevel {
    Note,
    Remark,
    Warning,
    Error,
    Fatal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// While the compiler driver read the arguments.
    Driver,
    Parse,
    /// While the extractor ran Sema for the request.
    Extraction,
}

/// The request item a diagnostic belongs to. Diagnostics without one belong
/// to the headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    /// The instantiation at this index of [`TranslationUnit::instantiations`].
    Instantiation(usize),
    /// The constant at this index of [`TranslationUnit::constants`].
    Constant(usize),
    /// Sema work done for this declaration: implicit members, exception
    /// specifications or completing a specialization. `None` when the
    /// declaration is not in the final graph.
    Decl(Option<DeclId>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diagnostic {
    pub level: DiagnosticLevel,
    pub message: String,
    pub location: Option<Location>,
    pub phase: Phase,
    pub attribution: Option<Attribution>,
}

impl Diagnostic {
    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self.level, DiagnosticLevel::Error | DiagnosticLevel::Fatal)
    }

    /// `file:line:col: level: message`, as a compiler writes it.
    #[must_use]
    pub fn render(&self, files: &Files) -> String {
        let level = match self.level {
            DiagnosticLevel::Note => "note",
            DiagnosticLevel::Remark => "remark",
            DiagnosticLevel::Warning => "warning",
            DiagnosticLevel::Error => "error",
            DiagnosticLevel::Fatal => "fatal error",
        };
        match self.location.and_then(|l| Some((files.path(l.file)?, l))) {
            Some((path, l)) => format!(
                "{}:{}:{}: {level}: {}",
                path.display(),
                l.line,
                l.col,
                self.message
            ),
            None => format!("{level}: {}", self.message),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectorStatus {
    Matched,
    Unmatched,
    /// Lookup found declarations it could not choose between; all are listed.
    Ambiguous,
}

/// How a selector reached a declaration other than by its own name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Via {
    UsingDeclaration(Option<Location>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SelectorResult {
    /// The normalised name the extractor looked up.
    pub selector: String,
    /// Every requested spelling that normalised to it.
    pub spellings: Vec<String>,
    pub status: SelectorStatus,
    pub decls: Vec<DeclId>,
    pub via: Vec<Via>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstantiationStatus {
    Complete,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Instantiation {
    pub spelling: String,
    pub spellings: Vec<String>,
    pub status: InstantiationStatus,
    pub reason: Option<String>,
    pub ty: Option<TypeId>,
    pub decl: Option<DeclId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstantStatus {
    Evaluated,
    NotConstant,
    NotFound,
    FunctionLikeMacro,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstantSource {
    Macro,
    Variable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Constant {
    pub name: String,
    pub spellings: Vec<String>,
    pub status: ConstantStatus,
    pub source: Option<ConstantSource>,
    /// As Clang prints the evaluated value.
    pub value: Option<String>,
    pub ty: Option<TypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Macro {
    pub name: String,
    pub function_like: Answer,
    pub tokens: String,
    pub location: Option<Location>,
}

/// All functions of one name declared in one scope that the graph holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OverloadSet {
    pub id: OverloadSetId,
    pub scope: Option<DeclId>,
    pub name: String,
    pub members: Vec<DeclId>,
}

/// Counts of the Sema work the extractor did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SemaWork {
    pub forced_implicit_members: u64,
    pub resolved_exception_specs: u64,
    /// Specializations completed because a use needed their layout.
    pub completed_specializations: u64,
    /// Walks of the request. Every completion starts a new one, so all
    /// facts are read after the last completion.
    pub passes: u64,
}

/// Time the extractor reported for its own work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timing {
    pub parse: Duration,
    pub extract: Duration,
    pub serialize: Duration,
    pub total: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Public,
    Protected,
    Private,
    /// Not a class member, or a member reached through a base that names
    /// it private: no access through the derived class.
    None,
}

/// Why a declaration is in the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Selected,
    Member,
    Parent,
    TypeUse,
    AliasUse,
    Template,
    TemplateArgument,
    Base,
    Nested,
    UsingMember,
    /// A member some class has through a base.
    InheritedMember,
    /// The class declaring a member some class has through a base.
    InheritedFrom,
    Overridden,
    AliasTargetSelected,
    Instantiated,
    MemberPointerClass,
    /// Stored by value: in a field, a base, a variable or a call.
    ByValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Inclusion {
    pub reason: Reason,
    pub from: Option<DeclId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Decl {
    pub id: DeclId,
    pub name: String,
    pub qualified_name: String,
    /// The qualified name with template arguments, as Clang prints it in
    /// diagnostics.
    pub display_name: String,
    /// Clang's unified symbol resolution string, when it has one.
    pub usr: Option<String>,
    pub parent: Option<DeclId>,
    pub location: Option<Location>,
    pub access: Access,
    pub implicit: Answer,
    /// Clang marked it invalid. What it reports may be a recovered guess.
    pub invalid: bool,
    /// Attributes as spelled, implicit ones left out.
    pub attributes: Vec<String>,
    pub comment: Option<String>,
    /// The first reasons it was included for.
    pub inclusion: Vec<Inclusion>,
    /// How many further reasons there were.
    pub more_inclusions: u32,
    pub entity: Entity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Entity {
    Namespace(Namespace),
    Record(Record),
    Enum(Enum),
    Alias(Alias),
    Function(Function),
    ClassTemplate(ClassTemplate),
    Variable(Variable),
    /// A declaration the protocol does not model, named by Clang's kind.
    Unsupported {
        clang_kind: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Namespace {
    pub is_inline: Answer,
    pub anonymous: Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    Struct,
    Class,
    Union,
}

/// What the uses of a record need from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// Only pointers and references to it: its declaration is enough.
    Declaration,
    /// Something stores it by value or the request wants its members.
    Layout,
}

/// How a record came to have, or not to have, the layout its uses need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completion {
    NotNeeded,
    AlreadyComplete,
    /// The extractor had Sema instantiate the specialization.
    Completed,
    /// Instantiating it raised an error. The error is attributed to this
    /// declaration and nothing else.
    Failed,
    /// A layout is needed and there is no definition to complete it from.
    Unavailable,
}

/// How much of a record the graph holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    /// Members, bases and traits.
    Full,
    /// A record from a system header that nothing selected: its name,
    /// layout and traits only.
    Reference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Layout {
    pub size: u64,
    pub align: u64,
    /// Size without tail padding.
    pub data_size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecordTraits {
    pub is_abstract: Answer,
    pub polymorphic: Answer,
    pub trivially_copyable: Answer,
    pub standard_layout: Answer,
    pub aggregate: Answer,
    pub is_final: Answer,
    pub passed_in_registers: Answer,
}

/// A type as written at one use.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TypeUse {
    pub ty: TypeId,
    pub spelling: String,
    /// The declaration holding it is invalid or the type contains errors:
    /// Clang's recovery may have put a guess here.
    pub invalid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Field {
    pub name: String,
    pub ty: TypeUse,
    pub access: Access,
    pub offset_bits: Option<u64>,
    pub bit_width: Option<u32>,
    pub mutable: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Base {
    pub ty: TypeId,
    pub decl: Option<DeclId>,
    pub access: Access,
    pub is_virtual: Answer,
    /// In bytes.
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StaticField {
    pub name: String,
    pub ty: TypeUse,
    pub access: Access,
}

/// A member brought in by a using-declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UsingMember {
    pub name: String,
    pub access: Access,
    pub target: DeclId,
}

/// How a class reaches a member it has through its bases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritancePath {
    /// Declared in a direct base, or reachable through one.
    DirectBase,
    /// Only through a base of a base.
    IndirectBase,
    /// Named by a using-declaration, in this class or in a base, including
    /// an inheriting constructor.
    UsingDeclaration,
}

/// What qualified lookup into the class makes of an inherited member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritedState {
    /// Lookup finds it.
    Visible,
    /// Lookup finds another declaration first, or, for a base's copy or
    /// move constructor or one a constructor of this class matches, the
    /// constructor is not inherited.
    Hidden,
    /// Lookup finds it among declarations from different subobjects.
    Ambiguous,
}

/// A member, by reference to where the graph holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberRef {
    /// A position in the declaring class's [`Record::fields`].
    Field(usize),
    /// A position in the declaring class's [`Record::static_fields`].
    StaticField(usize),
    /// A position in an enum's [`Enum::enumerators`].
    Enumerator { decl: DeclId, index: usize },
    /// A declaration with its own row: a function, a type, a template.
    Decl(DeclId),
}

/// A member a class has through its bases, as Clang's qualified lookup
/// into the class sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InheritedMember {
    pub name: String,
    pub member: MemberRef,
    /// A full record row.
    pub declaring_class: DeclId,
    /// The access it has when named through this class.
    pub access: Access,
    pub path: InheritancePath,
    /// The class whose using-declaration names it.
    pub using_in: Option<DeclId>,
    pub state: InheritedState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecializationKind {
    Undeclared,
    ImplicitInstantiation,
    ExplicitSpecialization,
    ExplicitInstantiationDeclaration,
    ExplicitInstantiationDefinition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Specialization {
    pub template: DeclId,
    pub args: Vec<TemplateArg>,
    /// How many trailing arguments equal their parameter's default; see
    /// [`NamedType::defaults`].
    pub defaults: usize,
    pub kind: SpecializationKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Record {
    pub tag: Tag,
    pub complete: Answer,
    pub redecls: u32,
    pub detail: Detail,
    /// Kept apart from [`Self::detail`]: needing a layout does not expose
    /// members.
    pub required: Requirement,
    pub completion: Completion,
    pub template: Option<Specialization>,
    pub layout: Option<Layout>,
    pub implicit_members_declared: bool,
    pub traits: RecordTraits,
    pub fields: Vec<Field>,
    pub bases: Vec<Base>,
    pub methods: Vec<DeclId>,
    pub nested: Vec<DeclId>,
    pub static_fields: Vec<StaticField>,
    pub member_templates: Vec<String>,
    pub using_members: Vec<UsingMember>,
    /// Every member it has through its bases, for a full record.
    pub inherited: Vec<InheritedMember>,
    /// Each special member slot, once every implicit member is declared:
    /// given exactly when [`Self::implicit_members_declared`] is.
    pub special_members: Option<Box<SpecialMembers>>,
}

/// Who declared the members of one special member slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotDeclared {
    /// At least one is user-declared, defaulted or deleted ones included.
    User,
    /// Only implicit declarations.
    Implicit,
    /// None: the class has no such member.
    NotDeclared,
}

/// One special member slot.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpecialSlot {
    pub declared: SlotDeclared,
    /// Every declaration in the slot is deleted; no when there is none.
    pub deleted: Answer,
    /// The declarations, also listed in [`Record::methods`].
    pub decls: Vec<DeclId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpecialMembers {
    pub default_constructor: SpecialSlot,
    pub copy_constructor: SpecialSlot,
    pub move_constructor: SpecialSlot,
    pub copy_assignment: SpecialSlot,
    pub move_assignment: SpecialSlot,
    pub destructor: SpecialSlot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Enumerator {
    pub name: String,
    /// Decimal, signed when the enum's type is.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Enum {
    pub scoped: Answer,
    pub complete: Answer,
    pub underlying: Option<TypeId>,
    pub enumerators: Vec<Enumerator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliasKeyword {
    Typedef,
    Using,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Alias {
    pub keyword: AliasKeyword,
    pub target: TypeId,
    pub canonical: TypeId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionRole {
    Free,
    Method,
    Constructor,
    Destructor,
    Conversion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Param {
    pub name: String,
    pub ty: TypeUse,
    pub has_default: Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExceptionState {
    Evaluated,
    /// Implicit or not yet instantiated, and Sema could not resolve it.
    Unevaluated,
    Dependent,
}

/// The exception specification as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExceptionSpecKind {
    None,
    Throw,
    Dynamic,
    MsAny,
    NothrowAttribute,
    Noexcept,
    NoexceptDependent,
    NoexceptFalse,
    NoexceptTrue,
    Implicit,
    Uninstantiated,
    Unparsed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExceptionSpec {
    pub state: ExceptionState,
    pub noexcept: Answer,
    pub kind: ExceptionSpecKind,
    /// The extractor had Sema resolve it.
    pub resolved_by_sema: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefQualifier {
    None,
    Lvalue,
    Rvalue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecialMember {
    DefaultConstructor,
    CopyConstructor,
    MoveConstructor,
    CopyAssignment,
    MoveAssignment,
    Destructor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Method {
    pub is_const: Answer,
    pub is_volatile: Answer,
    pub ref_qualifier: RefQualifier,
    pub is_static: Answer,
    pub is_virtual: Answer,
    pub pure: Answer,
    pub trivial: Answer,
    pub explicit: Answer,
    pub special: Option<SpecialMember>,
    pub overrides: Vec<DeclId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Function {
    pub role: FunctionRole,
    pub overload_set: OverloadSetId,
    pub ret: TypeUse,
    pub params: Vec<Param>,
    pub variadic: Answer,
    pub deleted: Answer,
    pub defaulted: Answer,
    pub explicitly_defaulted: Answer,
    pub constexpr: Answer,
    pub consteval: Answer,
    pub inline: Answer,
    /// The pattern of a function template rather than a function.
    pub template_pattern: Answer,
    pub exception: ExceptionSpec,
    /// Arguments of a function template specialization.
    pub template_args: Option<Vec<TemplateArg>>,
    /// How many trailing template arguments equal their parameter's
    /// default; see [`NamedType::defaults`].
    pub template_defaults: usize,
    pub method: Option<Method>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateParamKind {
    Type,
    Value,
    Template,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TemplateParam {
    pub kind: TemplateParamKind,
    pub name: String,
    pub pack: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClassTemplate {
    pub params: Vec<TemplateParam>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variable {
    pub ty: TypeUse,
    pub constexpr: Answer,
    pub value: Option<String>,
}

/// One argument of a template specialization. A parameter pack's arguments
/// are its elements, each in its place, as in the engine's `TemplateArg`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TemplateArg {
    Type(TypeId),
    /// A value of an integral or enumeration type.
    Integral {
        value: i128,
        ty: TypeId,
    },
    NullPtr(TypeId),
    /// An entity, for a parameter of reference type, or its address for one
    /// of pointer type.
    Declaration {
        decl: DeclId,
        address: bool,
    },
    /// A template template argument.
    Template {
        name: String,
        decl: Option<DeclId>,
    },
    /// A value-dependent expression or another argument the graph does not
    /// model, as Clang printed it.
    Opaque(String),
}

/// The qualifiers on one level of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct Cv {
    pub is_const: bool,
    pub is_volatile: bool,
    pub is_restrict: bool,
    pub address_space: Option<u32>,
}

/// A fundamental type, by the engine's names for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    Void,
    Bool,
    Char,
    SignedChar,
    UnsignedChar,
    WChar,
    Char8,
    Char16,
    Char32,
    Short,
    UnsignedShort,
    Int,
    UnsignedInt,
    Long,
    UnsignedLong,
    LongLong,
    UnsignedLongLong,
    Int128,
    UnsignedInt128,
    Float,
    Double,
    LongDouble,
    Float16,
    Float128,
    Half,
    BFloat16,
    /// `std::nullptr_t`.
    NullPtr,
}

/// What one of clang's extensions to C++ makes of the type it is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Extension {
    Complex,
    Atomic,
}

/// A class, enum or typedef by its declaration, with its template arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NamedType {
    pub decl: DeclId,
    /// `None` for a name which is no specialization.
    pub args: Option<Vec<TemplateArg>>,
    /// How many trailing arguments equal their parameter's default after
    /// substitution, by Clang's own test: the shortest spelling leaves
    /// them out. A written name counts only what was written; the
    /// canonical type has every argument. Zero once the list reaches a
    /// parameter pack.
    pub defaults: usize,
    /// For an alias template's specialization: the type it stands for.
    pub aliased: Option<TypeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionType {
    pub ret: TypeId,
    pub params: Vec<TypeId>,
    pub variadic: bool,
    /// The qualifiers of the object a member function is called on.
    pub object_cv: Cv,
    pub ref_qualifier: RefQualifier,
    /// As written.
    pub exception: ExceptionSpecKind,
    pub noexcept: Answer,
    /// Clang's name for it, such as `cdecl`.
    pub calling_convention: String,
}

/// One level of a type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Type {
    pub id: TypeId,
    /// Fully qualified, typedef names kept. For reading, not for matching.
    pub spelling: String,
    /// Itself when already canonical.
    pub canonical: TypeId,
    /// The qualifiers of this level.
    pub cv: Cv,
    pub shape: Shape,
}

/// What one level of a type is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    Builtin {
        builtin: Builtin,
        size_bits: Option<u64>,
    },
    Named(NamedType),
    Pointer(TypeId),
    LvalueReference(TypeId),
    RvalueReference(TypeId),
    /// A pointer to a member of `class`.
    MemberPointer {
        pointee: TypeId,
        class: Option<DeclId>,
    },
    /// `size` elements, or of unknown bound for `None`.
    Array {
        element: TypeId,
        size: Option<u64>,
    },
    Function(Box<FunctionType>),
    Extension {
        kind: Extension,
        of: TypeId,
    },
    /// Depends on a template parameter; named by Clang's type class.
    Dependent(String),
    /// A type the protocol does not model; named by Clang's type class.
    Unsupported(String),
}

/// What a scope around a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Namespace,
    Class,
    AnonymousNamespace,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Scope {
    pub kind: ScopeKind,
    pub name: String,
}

/// A declaration as C++ names it: the scopes around it, outermost first, and
/// its own name. The shape of the engine's `CppName`, every scope's kind
/// established by the graph.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CppName {
    pub scopes: Vec<Scope>,
    pub item: String,
}

impl CppName {
    /// Text a person reads: no leading `::`.
    #[must_use]
    pub fn written(&self) -> String {
        let mut out = String::new();
        for scope in &self.scopes {
            out.push_str(&scope.name);
            out.push_str("::");
        }
        out.push_str(&self.item);
        out
    }
}

/// One extraction, owned after the extractor has exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationUnit {
    pub(crate) status: ParseStatus,
    pub(crate) tool: ToolInfo,
    pub(crate) target: Target,
    pub(crate) files: Files,
    pub(crate) dependencies: Option<Dependencies>,
    pub(crate) selectors: Vec<SelectorResult>,
    pub(crate) instantiations: Vec<Instantiation>,
    pub(crate) constants: Vec<Constant>,
    pub(crate) macros: Vec<Macro>,
    pub(crate) decls: Vec<Decl>,
    pub(crate) types: Vec<Type>,
    pub(crate) overload_sets: Vec<OverloadSet>,
    pub(crate) invalid_decls: Vec<DeclId>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) sema: SemaWork,
    pub(crate) timing: Option<Timing>,
}

impl TranslationUnit {
    #[must_use]
    pub const fn status(&self) -> ParseStatus {
        self.status
    }

    #[must_use]
    pub const fn tool(&self) -> &ToolInfo {
        &self.tool
    }

    #[must_use]
    pub const fn target(&self) -> &Target {
        &self.target
    }

    #[must_use]
    pub const fn files(&self) -> &Files {
        &self.files
    }

    /// `None` when the request asked for no dependency list: not the same
    /// as an empty one.
    #[must_use]
    pub const fn dependencies(&self) -> Option<&Dependencies> {
        self.dependencies.as_ref()
    }

    #[must_use]
    pub fn selectors(&self) -> &[SelectorResult] {
        &self.selectors
    }

    #[must_use]
    pub fn instantiations(&self) -> &[Instantiation] {
        &self.instantiations
    }

    #[must_use]
    pub fn constants(&self) -> &[Constant] {
        &self.constants
    }

    #[must_use]
    pub fn macros(&self) -> &[Macro] {
        &self.macros
    }

    #[must_use]
    pub fn decls(&self) -> &[Decl] {
        &self.decls
    }

    #[must_use]
    pub fn types(&self) -> &[Type] {
        &self.types
    }

    #[must_use]
    pub fn overload_sets(&self) -> &[OverloadSet] {
        &self.overload_sets
    }

    /// Declarations that Clang marked invalid, that hold an invalid type use
    /// or whose Sema work raised an error.
    #[must_use]
    pub fn invalid_decls(&self) -> &[DeclId] {
        &self.invalid_decls
    }

    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub const fn sema_work(&self) -> SemaWork {
        self.sema
    }

    /// Present when the request asked for timing.
    #[must_use]
    pub const fn timing(&self) -> Option<Timing> {
        self.timing
    }

    #[must_use]
    pub fn decl(&self, id: DeclId) -> Option<&Decl> {
        self.decls.get(id.index())
    }

    #[must_use]
    pub fn ty(&self, id: TypeId) -> Option<&Type> {
        self.types.get(id.index())
    }

    #[must_use]
    pub fn overload_set(&self, id: OverloadSetId) -> Option<&OverloadSet> {
        self.overload_sets.get(id.index())
    }

    #[must_use]
    pub fn file(&self, id: FileId) -> Option<&FileEntry> {
        self.files.entries.get(id.index())
    }

    /// The file's path: its prefix joined with the rest.
    #[must_use]
    pub fn file_path(&self, id: FileId) -> Option<PathBuf> {
        self.files.path(id)
    }

    /// The first declaration with this qualified name.
    #[must_use]
    pub fn find(&self, qualified_name: &str) -> Option<&Decl> {
        self.decls
            .iter()
            .find(|d| d.qualified_name == qualified_name)
    }

    /// The result for a selector, by any spelling that was requested.
    #[must_use]
    pub fn selector(&self, spelling: &str) -> Option<&SelectorResult> {
        self.selectors
            .iter()
            .find(|s| s.spellings.iter().any(|x| x == spelling))
    }

    #[must_use]
    pub fn instantiation(&self, spelling: &str) -> Option<&Instantiation> {
        self.instantiations
            .iter()
            .find(|s| s.spellings.iter().any(|x| x == spelling))
    }

    #[must_use]
    pub fn constant(&self, name: &str) -> Option<&Constant> {
        self.constants
            .iter()
            .find(|s| s.spellings.iter().any(|x| x == name))
    }

    /// The enclosing declarations from the outermost scope inwards, the
    /// declaration itself last: the scope part of its identity.
    #[must_use]
    pub fn scope_chain(&self, id: DeclId) -> Vec<&Decl> {
        let mut chain = Vec::new();
        let mut next = self.decl(id);
        // Validation rejects parent cycles; the bound keeps a walk finite anyway.
        while let Some(decl) = next {
            if chain.len() > self.decls.len() {
                break;
            }
            chain.push(decl);
            next = decl.parent.and_then(|p| self.decl(p));
        }
        chain.reverse();
        chain
    }

    /// The declaration's name with the kind of every scope around it.
    /// Transparent scopes, such as `extern "C"` blocks, are not in the graph.
    #[must_use]
    pub fn cpp_name(&self, id: DeclId) -> Option<CppName> {
        let mut chain = self.scope_chain(id);
        let item = chain.pop()?.name.clone();
        let scopes = chain
            .into_iter()
            .map(|d| {
                let kind = match &d.entity {
                    Entity::Namespace(n) if n.anonymous.is_yes() => ScopeKind::AnonymousNamespace,
                    Entity::Namespace(_) => ScopeKind::Namespace,
                    _ => ScopeKind::Class,
                };
                let name = if kind == ScopeKind::AnonymousNamespace {
                    String::from("(anonymous namespace)")
                } else {
                    d.name.clone()
                };
                Scope { kind, name }
            })
            .collect();
        Some(CppName { scopes, item })
    }

    /// The canonical row of a type.
    #[must_use]
    pub fn canonical(&self, id: TypeId) -> Option<&Type> {
        self.ty(id).and_then(|t| self.ty(t.canonical))
    }
}

impl Decl {
    #[must_use]
    pub const fn as_record(&self) -> Option<&Record> {
        match &self.entity {
            Entity::Record(r) => Some(r),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_function(&self) -> Option<&Function> {
        match &self.entity {
            Entity::Function(f) => Some(f),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_alias(&self) -> Option<&Alias> {
        match &self.entity {
            Entity::Alias(a) => Some(a),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_enum(&self) -> Option<&Enum> {
        match &self.entity {
            Entity::Enum(e) => Some(e),
            _ => None,
        }
    }

    /// Whether `reason` is among the reasons it was included for.
    #[must_use]
    pub fn included_for(&self, reason: Reason) -> bool {
        self.inclusion.iter().any(|i| i.reason == reason)
    }
}
