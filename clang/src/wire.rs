// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Protocol 1 as it travels. Every struct rejects keys it does not know and
//! every enum rejects values it does not know: client and extractor are
//! released together and must agree exactly.

use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};

use crate::model::{
    Access, AliasKeyword, Answer, Builtin, Completion, ConstantSource, ConstantStatus, CxxAbi,
    Detail, DiagnosticLevel, ExceptionSpecKind, ExceptionState, Extension, FunctionRole,
    InheritancePath, InheritedState, InstantiationStatus, Origin, Phase, PrefixKind, Reason,
    RefQualifier, Requirement, SelectorStatus, SlotDeclared, SpecialMember, SpecializationKind,
    Tag, TemplateParamKind,
};

pub const PROTOCOL: u32 = 1;

/// `true`, `false` or `null`; a missing key is an error, not `null`.
impl<'de> Deserialize<'de> for Answer {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct AnswerVisitor;
        impl Visitor<'_> for AnswerVisitor {
            type Value = Answer;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("true, false or null")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Answer, E> {
                Ok(if v { Answer::Yes } else { Answer::No })
            }
            fn visit_unit<E: de::Error>(self) -> Result<Answer, E> {
                Ok(Answer::Unresolved)
            }
            fn visit_none<E: de::Error>(self) -> Result<Answer, E> {
                Ok(Answer::Unresolved)
            }
        }
        d.deserialize_any(AnswerVisitor)
    }
}

#[derive(Serialize)]
pub struct Request<'a> {
    pub protocol: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<&'a str>,
    pub input: Input<'a>,
    pub files: Vec<VirtualFile<'a>>,
    pub args: &'a [String],
    pub select: &'a [String],
    pub instantiate: &'a [String],
    pub constants: &'a [String],
    pub closure: &'a str,
    pub dependencies: &'a str,
    pub timing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_dir: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Input<'a> {
    Path { path: &'a str },
    Memory { name: &'a str, contents: &'a str },
}

#[derive(Serialize)]
pub struct VirtualFile<'a> {
    pub name: &'a str,
    pub contents: &'a str,
}

/// Read first, leniently, so that a newer extractor is reported as a
/// protocol mismatch rather than as a malformed response.
#[derive(Deserialize)]
pub struct ProtocolProbe {
    pub protocol: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub protocol: u32,
    pub tool: Tool,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Partial,
    Error,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    ProtocolMismatch,
    InputNotFound,
    DriverError,
    FatalError,
    NoAst,
    UnstableState,
    ClangErrors,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub protocol: u32,
    pub tool: Tool,
    pub status: Status,
    pub errors: Vec<ErrorItem>,
    pub target: Option<Target>,
    pub files: Files,
    pub dependencies: Option<Dependencies>,
    pub selectors: Vec<Selector>,
    pub instantiations: Vec<Instantiation>,
    pub constants: Vec<Constant>,
    pub macros: Vec<Macro>,
    pub decls: Vec<Decl>,
    pub types: Vec<Type>,
    pub overload_sets: Vec<OverloadSet>,
    pub invalid_decls: Vec<u32>,
    pub diagnostics: Vec<Diagnostic>,
    pub sema: Sema,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub version: String,
    pub llvm_version: String,
    pub clang_version: String,
    pub resource_dir: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorItem {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub triple: String,
    pub pointer_bits: u32,
    pub long_bits: u32,
    pub wchar_bits: u32,
    pub long_double_bits: u32,
    pub char_signed: Answer,
    pub cxx_abi: CxxAbi,
    pub cplusplus: u32,
    pub msvc_version: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    pub prefixes: Vec<Prefix>,
    pub entries: Vec<FileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prefix {
    pub kind: PrefixKind,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub prefix: Option<u32>,
    pub path: String,
    pub origin: Origin,
    pub system: bool,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Dependencies {
    Paths { files: Vec<u32> },
    IncludeEdges { edges: Vec<Edge> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub file: u32,
    pub included_from: Option<IncludedFrom>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct IncludedFrom {
    pub file: u32,
    pub line: u32,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Loc {
    pub file: u32,
    pub line: u32,
    pub col: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub level: DiagnosticLevel,
    pub message: String,
    pub loc: Option<Loc>,
    pub phase: Phase,
    pub attribution: Option<Attribution>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Attribution {
    Instantiation { index: u32 },
    Constant { index: u32 },
    Decl { decl: Option<u32> },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Via {
    UsingDeclaration { loc: Option<Loc> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    #[serde(rename = "selector")]
    pub name: String,
    pub spellings: Vec<String>,
    pub status: SelectorStatus,
    pub decls: Vec<u32>,
    pub via: Vec<Via>,
    pub reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instantiation {
    pub spelling: String,
    pub spellings: Vec<String>,
    pub status: InstantiationStatus,
    pub reason: Option<String>,
    #[serde(rename = "type")]
    pub ty: Option<u32>,
    pub decl: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constant {
    pub name: String,
    pub spellings: Vec<String>,
    pub status: ConstantStatus,
    pub source: Option<ConstantSource>,
    pub value: Option<String>,
    #[serde(rename = "type")]
    pub ty: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    pub function_like: Answer,
    pub tokens: String,
    pub loc: Option<Loc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverloadSet {
    pub id: u32,
    pub scope: Option<u32>,
    pub name: String,
    pub members: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sema {
    pub forced_implicit_members: u64,
    pub resolved_exception_specs: u64,
    pub completed_specializations: u64,
    pub passes: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inclusion {
    pub reason: Reason,
    pub from: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decl {
    pub id: u32,
    pub name: String,
    pub qualified_name: String,
    pub display_name: String,
    pub usr: Option<String>,
    pub parent: Option<u32>,
    pub loc: Option<Loc>,
    pub access: Access,
    pub implicit: Answer,
    pub invalid: bool,
    pub attrs: Vec<String>,
    pub comment: Option<String>,
    pub included_because: Vec<Inclusion>,
    pub more_reasons: u32,
    pub entity: Entity,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Entity {
    Namespace {
        inline: Answer,
        anonymous: Answer,
    },
    Record(Box<Record>),
    Enum {
        scoped: Answer,
        complete: Answer,
        underlying: Option<u32>,
        enumerators: Vec<Enumerator>,
    },
    Alias {
        keyword: AliasKeyword,
        target: u32,
        canonical: u32,
    },
    Function(Box<Function>),
    ClassTemplate {
        template_params: Vec<TemplateParam>,
    },
    Variable {
        #[serde(rename = "type")]
        ty: Use,
        constexpr: Answer,
        value: Option<String>,
    },
    Unsupported {
        clang_kind: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub tag: Tag,
    pub complete: Answer,
    pub redecls: u32,
    pub detail: Detail,
    pub required: Requirement,
    pub completion: Completion,
    pub template: Option<Specialization>,
    pub layout: Option<Layout>,
    pub implicit_members_declared: bool,
    pub traits: Traits,
    pub fields: Vec<Field>,
    pub bases: Vec<Base>,
    pub methods: Vec<u32>,
    pub nested: Vec<u32>,
    pub static_fields: Vec<StaticField>,
    pub member_templates: Vec<String>,
    pub using_members: Vec<UsingMember>,
    pub inherited: Vec<Inherited>,
    pub special_members: Option<SpecialMembers>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialMembers {
    pub default_constructor: SpecialSlot,
    pub copy_constructor: SpecialSlot,
    pub move_constructor: SpecialSlot,
    pub copy_assignment: SpecialSlot,
    pub move_assignment: SpecialSlot,
    pub destructor: SpecialSlot,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialSlot {
    pub declared: SlotDeclared,
    pub deleted: Answer,
    pub decls: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Specialization {
    pub template: u32,
    pub args: Vec<TemplateArg>,
    pub defaults: u32,
    #[serde(rename = "specialization_kind")]
    pub kind: SpecializationKind,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
    pub data_size: u64,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Traits {
    #[serde(rename = "abstract")]
    pub is_abstract: Answer,
    pub polymorphic: Answer,
    pub trivially_copyable: Answer,
    pub standard_layout: Answer,
    pub aggregate: Answer,
    #[serde(rename = "final")]
    pub is_final: Answer,
    pub passed_in_registers: Answer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Use {
    #[serde(rename = "type")]
    pub ty: u32,
    pub spelling: String,
    pub invalid: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    #[serde(rename = "type")]
    pub ty: u32,
    pub spelling: String,
    pub invalid: bool,
    pub name: String,
    pub access: Access,
    pub offset_bits: Option<u64>,
    pub bit_width: Option<u32>,
    pub mutable: Answer,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    #[serde(rename = "type")]
    pub ty: u32,
    pub decl: Option<u32>,
    pub access: Access,
    #[serde(rename = "virtual")]
    pub is_virtual: Answer,
    pub offset: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticField {
    #[serde(rename = "type")]
    pub ty: u32,
    pub spelling: String,
    pub invalid: bool,
    pub name: String,
    pub access: Access,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsingMember {
    pub name: String,
    pub access: Access,
    pub target: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inherited {
    pub name: String,
    pub member: MemberRef,
    pub declaring_class: u32,
    pub access: Access,
    pub path: InheritancePath,
    pub using_in: Option<u32>,
    pub state: InheritedState,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemberRef {
    Field {
        index: u32,
    },
    StaticField {
        index: u32,
    },
    Enumerator {
        #[serde(rename = "enum")]
        decl: u32,
        index: u32,
    },
    Decl {
        decl: u32,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enumerator {
    pub name: String,
    pub value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Param {
    #[serde(rename = "type")]
    pub ty: u32,
    pub spelling: String,
    pub invalid: bool,
    pub name: String,
    pub has_default: Answer,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub state: ExceptionState,
    pub noexcept: Answer,
    pub spec: ExceptionSpecKind,
    pub resolved_by_sema: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Method {
    #[serde(rename = "const")]
    pub is_const: Answer,
    #[serde(rename = "volatile")]
    pub is_volatile: Answer,
    pub ref_qualifier: RefQualifier,
    #[serde(rename = "static")]
    pub is_static: Answer,
    #[serde(rename = "virtual")]
    pub is_virtual: Answer,
    pub pure: Answer,
    pub trivial: Answer,
    pub explicit: Answer,
    pub special: Option<SpecialMember>,
    pub overrides: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub role: FunctionRole,
    pub overload_set: u32,
    #[serde(rename = "return")]
    pub ret: Use,
    pub params: Vec<Param>,
    pub variadic: Answer,
    pub deleted: Answer,
    pub defaulted: Answer,
    pub explicitly_defaulted: Answer,
    pub constexpr: Answer,
    pub consteval: Answer,
    pub inline: Answer,
    pub template_pattern: Answer,
    pub exception: Exception,
    pub template_args: Option<Vec<TemplateArg>>,
    pub template_defaults: u32,
    pub method: Option<Method>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateParam {
    pub kind: TemplateParamKind,
    pub name: String,
    pub pack: Answer,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TemplateArg {
    Type {
        #[serde(rename = "type")]
        ty: u32,
    },
    Integral {
        value: String,
        #[serde(rename = "type")]
        ty: u32,
    },
    NullPtr {
        #[serde(rename = "type")]
        ty: u32,
    },
    Declaration {
        decl: u32,
        address: bool,
    },
    Template {
        name: String,
        decl: Option<u32>,
    },
    Opaque {
        spelling: String,
    },
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Cv {
    #[serde(rename = "const")]
    pub is_const: bool,
    #[serde(rename = "volatile")]
    pub is_volatile: bool,
    pub restrict: bool,
    pub address_space: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Type {
    pub id: u32,
    pub spelling: String,
    pub canonical: u32,
    pub cv: Cv,
    pub shape: Shape,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Builtin {
        builtin: Builtin,
        size_bits: Option<u64>,
    },
    Named {
        decl: u32,
        args: Option<Vec<TemplateArg>>,
        defaults: u32,
        aliased: Option<u32>,
    },
    Pointer {
        pointee: u32,
    },
    LvalueReference {
        pointee: u32,
    },
    RvalueReference {
        pointee: u32,
    },
    MemberPointer {
        pointee: u32,
        class: Option<u32>,
    },
    Array {
        element: u32,
        size: Option<u64>,
    },
    Function(Box<FunctionShape>),
    Extension {
        extension: Extension,
        of: u32,
    },
    Dependent {
        clang_class: String,
    },
    Unsupported {
        clang_class: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionShape {
    #[serde(rename = "return")]
    pub ret: u32,
    pub params: Vec<u32>,
    pub variadic: bool,
    pub object_cv: Cv,
    pub ref_qualifier: RefQualifier,
    pub exception_spec: ExceptionSpecKind,
    pub noexcept: Answer,
    pub calling_convention: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub parse: u64,
    pub extract: u64,
    pub serialize: u64,
    pub total: u64,
}
