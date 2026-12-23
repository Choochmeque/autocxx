// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! From the wire to the graph. Every id is checked against its table here,
//! which is the only place ids are made.

use std::path::PathBuf;

use crate::error::Error;
use crate::model::{
    Alias, Attribution, Base, ClassTemplate, Constant, Cv, Decl, DeclId, Dependencies, Diagnostic,
    Entity, Enum, Enumerator, ExceptionSpec, Field, FileEntry, FileId, Files, Function,
    FunctionType, IncludeEdge, Inclusion, InheritedMember, Instantiation, Layout, Location, Macro,
    MemberRef, Method, NamedType, Namespace, OverloadSet, OverloadSetId, Param, Prefix, PrefixId,
    Record, RecordTraits, SelectorResult, SemaWork, Shape, SpecialMembers, SpecialSlot,
    Specialization, StaticField, Target, TemplateArg, TemplateParam, ToolInfo, Type, TypeId,
    TypeUse, UsingMember, Variable, Via,
};
use crate::wire;

/// The sizes of the tables ids point into.
#[derive(Clone, Copy)]
pub struct Tables {
    decls: usize,
    types: usize,
    files: usize,
    prefixes: usize,
    overload_sets: usize,
}

impl Tables {
    pub const fn of(r: &wire::Response) -> Self {
        Self {
            decls: r.decls.len(),
            types: r.types.len(),
            files: r.files.entries.len(),
            prefixes: r.files.prefixes.len(),
            overload_sets: r.overload_sets.len(),
        }
    }

    /// Tables with only the file table filled, for error responses.
    pub const fn files_only(files: usize, prefixes: usize) -> Self {
        Self {
            decls: 0,
            types: 0,
            files,
            prefixes,
            overload_sets: 0,
        }
    }

    fn check(id: u32, len: usize, what: &str) -> Result<u32, Error> {
        if usize::try_from(id).is_ok_and(|i| i < len) {
            Ok(id)
        } else {
            Err(Error::InvalidGraph {
                reason: format!("{what} id {id} is out of range ({len} rows)"),
            })
        }
    }

    pub fn decl(self, id: u32) -> Result<DeclId, Error> {
        Self::check(id, self.decls, "decl").map(DeclId)
    }

    pub fn ty(self, id: u32) -> Result<TypeId, Error> {
        Self::check(id, self.types, "type").map(TypeId)
    }

    pub fn file(self, id: u32) -> Result<FileId, Error> {
        Self::check(id, self.files, "file").map(FileId)
    }

    fn prefix(self, id: u32) -> Result<PrefixId, Error> {
        Self::check(id, self.prefixes, "prefix").map(PrefixId)
    }

    fn overload_set(self, id: u32) -> Result<OverloadSetId, Error> {
        Self::check(id, self.overload_sets, "overload set").map(OverloadSetId)
    }

    fn decls(self, ids: &[u32]) -> Result<Vec<DeclId>, Error> {
        ids.iter().map(|&i| self.decl(i)).collect()
    }

    fn opt_decl(self, id: Option<u32>) -> Result<Option<DeclId>, Error> {
        id.map(|i| self.decl(i)).transpose()
    }

    fn opt_ty(self, id: Option<u32>) -> Result<Option<TypeId>, Error> {
        id.map(|i| self.ty(i)).transpose()
    }

    pub fn loc(self, l: Option<wire::Loc>) -> Result<Option<Location>, Error> {
        l.map(|l| {
            Ok(Location {
                file: self.file(l.file)?,
                line: l.line,
                col: l.col,
            })
        })
        .transpose()
    }

    fn type_use(self, ty: u32, spelling: String, invalid: bool) -> Result<TypeUse, Error> {
        Ok(TypeUse {
            ty: self.ty(ty)?,
            spelling,
            invalid,
        })
    }
}

/// Row `i` of a table must carry id `i`.
fn in_place(id: u32, row: usize, what: &str) -> Result<(), Error> {
    if usize::try_from(id).is_ok_and(|i| i == row) {
        Ok(())
    } else {
        Err(Error::InvalidGraph {
            reason: format!("{what} row {row} carries id {id}"),
        })
    }
}

pub fn tool(t: wire::Tool, protocol: u32) -> ToolInfo {
    ToolInfo {
        protocol,
        version: t.version,
        llvm_version: t.llvm_version,
        clang_version: t.clang_version,
        resource_dir: PathBuf::from(t.resource_dir),
    }
}

pub fn files(f: wire::Files, t: Tables) -> Result<Files, Error> {
    let prefixes = f
        .prefixes
        .into_iter()
        .map(|p| Prefix {
            kind: p.kind,
            path: PathBuf::from(p.path),
        })
        .collect();
    let entries = f
        .entries
        .into_iter()
        .map(|e| {
            Ok(FileEntry {
                prefix: e.prefix.map(|p| t.prefix(p)).transpose()?,
                path: e.path,
                origin: e.origin,
                system: e.system,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Files { prefixes, entries })
}

pub fn dependencies(
    d: Option<wire::Dependencies>,
    t: Tables,
) -> Result<Option<Dependencies>, Error> {
    let Some(d) = d else {
        return Ok(None);
    };
    Ok(Some(match d {
        wire::Dependencies::Paths { files } => Dependencies::Paths(
            files
                .into_iter()
                .map(|f| t.file(f))
                .collect::<Result<_, Error>>()?,
        ),
        wire::Dependencies::IncludeEdges { edges } => Dependencies::IncludeEdges(
            edges
                .into_iter()
                .map(|e| {
                    Ok(IncludeEdge {
                        file: t.file(e.file)?,
                        included_from: e
                            .included_from
                            .map(|i| Ok::<_, Error>((t.file(i.file)?, i.line)))
                            .transpose()?,
                    })
                })
                .collect::<Result<_, Error>>()?,
        ),
    }))
}

pub fn diagnostics(
    d: Vec<wire::Diagnostic>,
    t: Tables,
) -> Result<Vec<crate::model::Diagnostic>, Error> {
    d.into_iter()
        .map(|d| {
            let attribution = match d.attribution {
                None => None,
                Some(wire::Attribution::Instantiation { index }) => {
                    Some(Attribution::Instantiation(index_of(index)?))
                }
                Some(wire::Attribution::Constant { index }) => {
                    Some(Attribution::Constant(index_of(index)?))
                }
                Some(wire::Attribution::Decl { decl }) => {
                    Some(Attribution::Decl(t.opt_decl(decl)?))
                }
            };
            Ok(Diagnostic {
                level: d.level,
                message: d.message,
                location: t.loc(d.loc)?,
                phase: d.phase,
                attribution,
            })
        })
        .collect()
}

fn index_of(i: u32) -> Result<usize, Error> {
    usize::try_from(i).map_err(|_| Error::InvalidGraph {
        reason: format!("index {i} does not fit this platform"),
    })
}

pub fn target(t: wire::Target) -> Target {
    Target {
        triple: t.triple,
        pointer_bits: t.pointer_bits,
        long_bits: t.long_bits,
        wchar_bits: t.wchar_bits,
        long_double_bits: t.long_double_bits,
        char_signed: t.char_signed,
        cxx_abi: t.cxx_abi,
        cplusplus: t.cplusplus,
        msvc_version: t.msvc_version,
    }
}

pub fn selectors(s: Vec<wire::Selector>, t: Tables) -> Result<Vec<SelectorResult>, Error> {
    s.into_iter()
        .map(|s| {
            Ok(SelectorResult {
                selector: s.name,
                spellings: s.spellings,
                status: s.status,
                decls: t.decls(&s.decls)?,
                via: s
                    .via
                    .into_iter()
                    .map(|v| match v {
                        wire::Via::UsingDeclaration { loc } => {
                            Ok(Via::UsingDeclaration(t.loc(loc)?))
                        }
                    })
                    .collect::<Result<_, Error>>()?,
                reason: s.reason,
            })
        })
        .collect()
}

pub fn instantiations(v: Vec<wire::Instantiation>, t: Tables) -> Result<Vec<Instantiation>, Error> {
    v.into_iter()
        .map(|i| {
            Ok(Instantiation {
                spelling: i.spelling,
                spellings: i.spellings,
                status: i.status,
                reason: i.reason,
                ty: t.opt_ty(i.ty)?,
                decl: t.opt_decl(i.decl)?,
            })
        })
        .collect()
}

pub fn constants(v: Vec<wire::Constant>, t: Tables) -> Result<Vec<Constant>, Error> {
    v.into_iter()
        .map(|c| {
            Ok(Constant {
                name: c.name,
                spellings: c.spellings,
                status: c.status,
                source: c.source,
                value: c.value,
                ty: t.opt_ty(c.ty)?,
            })
        })
        .collect()
}

pub fn macros(v: Vec<wire::Macro>, t: Tables) -> Result<Vec<Macro>, Error> {
    v.into_iter()
        .map(|m| {
            Ok(Macro {
                name: m.name,
                function_like: m.function_like,
                tokens: m.tokens,
                location: t.loc(m.loc)?,
            })
        })
        .collect()
}

pub fn overload_sets(v: Vec<wire::OverloadSet>, t: Tables) -> Result<Vec<OverloadSet>, Error> {
    v.into_iter()
        .enumerate()
        .map(|(row, s)| {
            in_place(s.id, row, "overload set")?;
            Ok(OverloadSet {
                id: t.overload_set(s.id)?,
                scope: t.opt_decl(s.scope)?,
                name: s.name,
                members: t.decls(&s.members)?,
            })
        })
        .collect()
}

pub const fn sema(s: &wire::Sema) -> SemaWork {
    SemaWork {
        forced_implicit_members: s.forced_implicit_members,
        resolved_exception_specs: s.resolved_exception_specs,
        completed_specializations: s.completed_specializations,
        passes: s.passes,
    }
}

fn template_arg(a: wire::TemplateArg, t: Tables) -> Result<TemplateArg, Error> {
    Ok(match a {
        wire::TemplateArg::Type { ty } => TemplateArg::Type(t.ty(ty)?),
        wire::TemplateArg::Integral { value, ty } => TemplateArg::Integral {
            value: value.parse().map_err(|_| Error::InvalidGraph {
                reason: format!("template argument value {value:?} is not an integer"),
            })?,
            ty: t.ty(ty)?,
        },
        wire::TemplateArg::NullPtr { ty } => TemplateArg::NullPtr(t.ty(ty)?),
        wire::TemplateArg::Declaration { decl, address } => TemplateArg::Declaration {
            decl: t.decl(decl)?,
            address,
        },
        wire::TemplateArg::Template { name, decl } => TemplateArg::Template {
            name,
            decl: t.opt_decl(decl)?,
        },
        wire::TemplateArg::Opaque { spelling } => TemplateArg::Opaque(spelling),
    })
}

/// A count of trailing defaults, within the list it counts.
fn defaults(n: u32, args: usize) -> Result<usize, Error> {
    index_of(n)
        .ok()
        .filter(|&d| d <= args)
        .ok_or_else(|| Error::InvalidGraph {
            reason: format!("{n} trailing defaults in a list of {args} arguments"),
        })
}

fn special_slot(s: &wire::SpecialSlot, t: Tables) -> Result<SpecialSlot, Error> {
    Ok(SpecialSlot {
        declared: s.declared,
        deleted: s.deleted,
        decls: t.decls(&s.decls)?,
    })
}

fn special_members(s: &wire::SpecialMembers, t: Tables) -> Result<Box<SpecialMembers>, Error> {
    Ok(Box::new(SpecialMembers {
        default_constructor: special_slot(&s.default_constructor, t)?,
        copy_constructor: special_slot(&s.copy_constructor, t)?,
        move_constructor: special_slot(&s.move_constructor, t)?,
        copy_assignment: special_slot(&s.copy_assignment, t)?,
        move_assignment: special_slot(&s.move_assignment, t)?,
        destructor: special_slot(&s.destructor, t)?,
    }))
}

fn template_args(v: Vec<wire::TemplateArg>, t: Tables) -> Result<Vec<TemplateArg>, Error> {
    v.into_iter().map(|a| template_arg(a, t)).collect()
}

fn record(r: wire::Record, t: Tables) -> Result<Record, Error> {
    Ok(Record {
        tag: r.tag,
        complete: r.complete,
        redecls: r.redecls,
        detail: r.detail,
        required: r.required,
        completion: r.completion,
        template: r
            .template
            .map(|s| {
                let args = template_args(s.args, t)?;
                Ok::<_, Error>(Specialization {
                    template: t.decl(s.template)?,
                    defaults: defaults(s.defaults, args.len())?,
                    args,
                    kind: s.kind,
                })
            })
            .transpose()?,
        layout: r.layout.map(|l| Layout {
            size: l.size,
            align: l.align,
            data_size: l.data_size,
        }),
        implicit_members_declared: r.implicit_members_declared,
        traits: RecordTraits {
            is_abstract: r.traits.is_abstract,
            polymorphic: r.traits.polymorphic,
            trivially_copyable: r.traits.trivially_copyable,
            standard_layout: r.traits.standard_layout,
            aggregate: r.traits.aggregate,
            is_final: r.traits.is_final,
            passed_in_registers: r.traits.passed_in_registers,
        },
        fields: r
            .fields
            .into_iter()
            .map(|f| {
                Ok(Field {
                    name: f.name,
                    ty: t.type_use(f.ty, f.spelling, f.invalid)?,
                    access: f.access,
                    offset_bits: f.offset_bits,
                    bit_width: f.bit_width,
                    mutable: f.mutable,
                })
            })
            .collect::<Result<_, Error>>()?,
        bases: r
            .bases
            .into_iter()
            .map(|b| {
                Ok(Base {
                    ty: t.ty(b.ty)?,
                    decl: t.opt_decl(b.decl)?,
                    access: b.access,
                    is_virtual: b.is_virtual,
                    offset: b.offset,
                })
            })
            .collect::<Result<_, Error>>()?,
        methods: t.decls(&r.methods)?,
        nested: t.decls(&r.nested)?,
        static_fields: r
            .static_fields
            .into_iter()
            .map(|s| {
                Ok(StaticField {
                    name: s.name,
                    ty: t.type_use(s.ty, s.spelling, s.invalid)?,
                    access: s.access,
                })
            })
            .collect::<Result<_, Error>>()?,
        member_templates: r.member_templates,
        using_members: r
            .using_members
            .into_iter()
            .map(|u| {
                Ok(UsingMember {
                    name: u.name,
                    access: u.access,
                    target: t.decl(u.target)?,
                })
            })
            .collect::<Result<_, Error>>()?,
        inherited: r
            .inherited
            .into_iter()
            .map(|i| inherited(i, t))
            .collect::<Result<_, Error>>()?,
        special_members: r
            .special_members
            .map(|s| special_members(&s, t))
            .transpose()?,
    })
}

fn inherited(i: wire::Inherited, t: Tables) -> Result<InheritedMember, Error> {
    Ok(InheritedMember {
        name: i.name,
        member: match i.member {
            wire::MemberRef::Field { index } => MemberRef::Field(index_of(index)?),
            wire::MemberRef::StaticField { index } => MemberRef::StaticField(index_of(index)?),
            wire::MemberRef::Enumerator { decl, index } => MemberRef::Enumerator {
                decl: t.decl(decl)?,
                index: index_of(index)?,
            },
            wire::MemberRef::Decl { decl } => MemberRef::Decl(t.decl(decl)?),
        },
        declaring_class: t.decl(i.declaring_class)?,
        access: i.access,
        path: i.path,
        using_in: t.opt_decl(i.using_in)?,
        state: i.state,
    })
}

fn function(f: wire::Function, t: Tables) -> Result<Function, Error> {
    Ok(Function {
        role: f.role,
        overload_set: t.overload_set(f.overload_set)?,
        ret: t.type_use(f.ret.ty, f.ret.spelling, f.ret.invalid)?,
        params: f
            .params
            .into_iter()
            .map(|p| {
                Ok(Param {
                    name: p.name,
                    ty: t.type_use(p.ty, p.spelling, p.invalid)?,
                    has_default: p.has_default,
                })
            })
            .collect::<Result<_, Error>>()?,
        variadic: f.variadic,
        deleted: f.deleted,
        defaulted: f.defaulted,
        explicitly_defaulted: f.explicitly_defaulted,
        constexpr: f.constexpr,
        consteval: f.consteval,
        inline: f.inline,
        template_pattern: f.template_pattern,
        exception: ExceptionSpec {
            state: f.exception.state,
            noexcept: f.exception.noexcept,
            kind: f.exception.spec,
            resolved_by_sema: f.exception.resolved_by_sema,
        },
        template_defaults: defaults(
            f.template_defaults,
            f.template_args.as_ref().map_or(0, Vec::len),
        )?,
        template_args: f.template_args.map(|a| template_args(a, t)).transpose()?,
        method: f
            .method
            .map(|m| {
                Ok::<_, Error>(Method {
                    is_const: m.is_const,
                    is_volatile: m.is_volatile,
                    ref_qualifier: m.ref_qualifier,
                    is_static: m.is_static,
                    is_virtual: m.is_virtual,
                    pure: m.pure,
                    trivial: m.trivial,
                    explicit: m.explicit,
                    special: m.special,
                    overrides: t.decls(&m.overrides)?,
                })
            })
            .transpose()?,
    })
}

fn entity(e: wire::Entity, t: Tables) -> Result<Entity, Error> {
    Ok(match e {
        wire::Entity::Namespace { inline, anonymous } => Entity::Namespace(Namespace {
            is_inline: inline,
            anonymous,
        }),
        wire::Entity::Record(r) => Entity::Record(record(*r, t)?),
        wire::Entity::Enum {
            scoped,
            complete,
            underlying,
            enumerators,
        } => Entity::Enum(Enum {
            scoped,
            complete,
            underlying: t.opt_ty(underlying)?,
            enumerators: enumerators
                .into_iter()
                .map(|e| Enumerator {
                    name: e.name,
                    value: e.value,
                })
                .collect(),
        }),
        wire::Entity::Alias {
            keyword,
            target,
            canonical,
        } => Entity::Alias(Alias {
            keyword,
            target: t.ty(target)?,
            canonical: t.ty(canonical)?,
        }),
        wire::Entity::Function(f) => Entity::Function(function(*f, t)?),
        wire::Entity::ClassTemplate { template_params } => Entity::ClassTemplate(ClassTemplate {
            params: template_params
                .into_iter()
                .map(|p| TemplateParam {
                    kind: p.kind,
                    name: p.name,
                    pack: p.pack,
                })
                .collect(),
        }),
        wire::Entity::Variable {
            ty,
            constexpr,
            value,
        } => Entity::Variable(Variable {
            ty: t.type_use(ty.ty, ty.spelling, ty.invalid)?,
            constexpr,
            value,
        }),
        wire::Entity::Unsupported { clang_kind } => Entity::Unsupported { clang_kind },
    })
}

pub fn decls(v: Vec<wire::Decl>, t: Tables) -> Result<Vec<Decl>, Error> {
    let decls: Vec<Decl> = v
        .into_iter()
        .enumerate()
        .map(|(row, d)| {
            in_place(d.id, row, "decl")?;
            Ok(Decl {
                id: t.decl(d.id)?,
                name: d.name,
                qualified_name: d.qualified_name,
                display_name: d.display_name,
                usr: d.usr,
                parent: t.opt_decl(d.parent)?,
                location: t.loc(d.loc)?,
                access: d.access,
                implicit: d.implicit,
                invalid: d.invalid,
                attributes: d.attrs,
                comment: d.comment,
                inclusion: d
                    .included_because
                    .into_iter()
                    .map(|i| {
                        Ok(Inclusion {
                            reason: i.reason,
                            from: t.opt_decl(i.from)?,
                        })
                    })
                    .collect::<Result<_, Error>>()?,
                more_inclusions: d.more_reasons,
                entity: entity(d.entity, t)?,
            })
        })
        .collect::<Result<_, Error>>()?;
    reject_parent_cycles(&decls)?;
    Ok(decls)
}

/// A parent chain must end: the scope of a declaration is a finite path.
fn reject_parent_cycles(decls: &[Decl]) -> Result<(), Error> {
    for start in decls {
        let mut steps = 0usize;
        let mut next = start.parent;
        while let Some(p) = next {
            steps += 1;
            if steps > decls.len() {
                return Err(Error::InvalidGraph {
                    reason: format!("the parents of decl {} form a cycle", start.id.0),
                });
            }
            next = decls.get(p.index()).and_then(|d| d.parent);
        }
    }
    Ok(())
}

const fn cv(c: wire::Cv) -> Cv {
    Cv {
        is_const: c.is_const,
        is_volatile: c.is_volatile,
        is_restrict: c.restrict,
        address_space: c.address_space,
    }
}

fn shape(s: wire::Shape, t: Tables) -> Result<Shape, Error> {
    Ok(match s {
        wire::Shape::Builtin { builtin, size_bits } => Shape::Builtin { builtin, size_bits },
        wire::Shape::Named {
            decl,
            args,
            defaults: n,
            aliased,
        } => Shape::Named(NamedType {
            decl: t.decl(decl)?,
            defaults: defaults(n, args.as_ref().map_or(0, Vec::len))?,
            args: args.map(|a| template_args(a, t)).transpose()?,
            aliased: t.opt_ty(aliased)?,
        }),
        wire::Shape::Pointer { pointee } => Shape::Pointer(t.ty(pointee)?),
        wire::Shape::LvalueReference { pointee } => Shape::LvalueReference(t.ty(pointee)?),
        wire::Shape::RvalueReference { pointee } => Shape::RvalueReference(t.ty(pointee)?),
        wire::Shape::MemberPointer { pointee, class } => Shape::MemberPointer {
            pointee: t.ty(pointee)?,
            class: t.opt_decl(class)?,
        },
        wire::Shape::Array { element, size } => Shape::Array {
            element: t.ty(element)?,
            size,
        },
        wire::Shape::Function(f) => Shape::Function(Box::new(FunctionType {
            ret: t.ty(f.ret)?,
            params: f
                .params
                .into_iter()
                .map(|p| t.ty(p))
                .collect::<Result<_, Error>>()?,
            variadic: f.variadic,
            object_cv: cv(f.object_cv),
            ref_qualifier: f.ref_qualifier,
            exception: f.exception_spec,
            noexcept: f.noexcept,
            calling_convention: f.calling_convention,
        })),
        wire::Shape::Extension { extension, of } => Shape::Extension {
            kind: extension,
            of: t.ty(of)?,
        },
        wire::Shape::Dependent { clang_class } => Shape::Dependent(clang_class),
        wire::Shape::Unsupported { clang_class } => Shape::Unsupported(clang_class),
    })
}

const fn arg_type(a: &TemplateArg) -> Option<TypeId> {
    match a {
        TemplateArg::Type(t) | TemplateArg::Integral { ty: t, .. } | TemplateArg::NullPtr(t) => {
            Some(*t)
        }
        TemplateArg::Declaration { .. } | TemplateArg::Template { .. } | TemplateArg::Opaque(_) => {
            None
        }
    }
}

/// The types a shape is built from.
fn components(s: &Shape) -> Vec<TypeId> {
    let mut out = Vec::new();
    match s {
        Shape::Pointer(t)
        | Shape::LvalueReference(t)
        | Shape::RvalueReference(t)
        | Shape::MemberPointer { pointee: t, .. }
        | Shape::Array { element: t, .. }
        | Shape::Extension { of: t, .. } => out.push(*t),
        Shape::Function(f) => {
            out.push(f.ret);
            out.extend(&f.params);
        }
        Shape::Named(n) => {
            out.extend(n.args.iter().flatten().filter_map(arg_type));
            out.extend(n.aliased);
        }
        Shape::Builtin { .. } | Shape::Dependent(_) | Shape::Unsupported(_) => {}
    }
    out
}

/// A type row comes after every type it is built from and after its
/// canonical row, so no walk over types can loop.
pub fn types(v: Vec<wire::Type>, t: Tables) -> Result<Vec<Type>, Error> {
    v.into_iter()
        .enumerate()
        .map(|(row, ty)| {
            in_place(ty.id, row, "type")?;
            let ty = Type {
                id: t.ty(ty.id)?,
                spelling: ty.spelling,
                canonical: t.ty(ty.canonical)?,
                cv: cv(ty.cv),
                shape: shape(ty.shape, t)?,
            };
            let later = components(&ty.shape)
                .into_iter()
                .find(|c| c.index() >= row)
                .or_else(|| (ty.canonical.index() > row).then_some(ty.canonical));
            if let Some(c) = later {
                return Err(Error::InvalidGraph {
                    reason: format!(
                        "type {row} is built from type {}, which does not precede it",
                        c.0
                    ),
                });
            }
            Ok(ty)
        })
        .collect()
}

/// Every function names the overload set it is in, and that set lists it.
pub fn check_overload_sets(decls: &[Decl], sets: &[OverloadSet]) -> Result<(), Error> {
    for d in decls {
        if let Entity::Function(f) = &d.entity {
            let listed = sets
                .get(f.overload_set.index())
                .is_some_and(|s| s.members.contains(&d.id));
            if !listed {
                return Err(Error::InvalidGraph {
                    reason: format!(
                        "decl {} names overload set {}, which does not list it",
                        d.id.0, f.overload_set.0
                    ),
                });
            }
        }
    }
    for s in sets {
        for m in &s.members {
            let back = decls
                .get(m.index())
                .and_then(Decl::as_function)
                .is_some_and(|f| f.overload_set == s.id);
            if !back {
                return Err(Error::InvalidGraph {
                    reason: format!(
                        "overload set {} lists decl {}, which is not in it",
                        s.id.0, m.0
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Each inherited member names a full record as its class and a position
/// that exists in the row holding it; each special member is a method of
/// its record.
pub fn check_records(decls: &[Decl]) -> Result<(), Error> {
    let full_record = |id: DeclId| {
        decls
            .get(id.index())
            .and_then(Decl::as_record)
            .filter(|r| r.detail == crate::model::Detail::Full)
    };
    for d in decls {
        let Some(r) = d.as_record() else { continue };
        for i in &r.inherited {
            let bad = |what: &str| Error::InvalidGraph {
                reason: format!("decl {} inherits {} {what}", d.id.0, i.name),
            };
            let owner = full_record(i.declaring_class)
                .ok_or_else(|| bad("from a decl that is not a full record"))?;
            if i.using_in.is_some_and(|u| full_record(u).is_none()) {
                return Err(bad("through a using-declaration outside a full record"));
            }
            let exists = match i.member {
                MemberRef::Field(n) => n < owner.fields.len(),
                MemberRef::StaticField(n) => n < owner.static_fields.len(),
                MemberRef::Enumerator { decl, index } => decls
                    .get(decl.index())
                    .and_then(Decl::as_enum)
                    .is_some_and(|e| index < e.enumerators.len()),
                MemberRef::Decl(_) => true,
            };
            if !exists {
                return Err(bad("at a position its holder does not have"));
            }
        }
        if let Some(s) = &r.special_members {
            let slots = [
                &s.default_constructor,
                &s.copy_constructor,
                &s.move_constructor,
                &s.copy_assignment,
                &s.move_assignment,
                &s.destructor,
            ];
            for slot in slots {
                if let Some(m) = slot.decls.iter().find(|m| !r.methods.contains(m)) {
                    return Err(Error::InvalidGraph {
                        reason: format!(
                            "decl {} names special member {}, which is not its method",
                            d.id.0, m.0
                        ),
                    });
                }
            }
        }
    }
    Ok(())
}
