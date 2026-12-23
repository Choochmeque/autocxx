// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The graph as text: one block per declaration, in id order, then one line
//! per type. It is the artefact to diff in tests and attach to bug reports.
//!
//! Nothing machine-specific is written: no tool version, no timing, and a
//! path under a known prefix is written from that prefix's kind,
//! `<working_dir>/a.h`.

use std::fmt::{self, Display, Formatter, Write};

use crate::model::{
    Answer, Attribution, Constant, Cv, Decl, DeclId, Dependencies, Entity, Files, Function,
    Location, MemberRef, Record, Shape, SpecialMembers, TemplateArg, TranslationUnit, Type,
    TypeUse,
};

/// Text for one [`TranslationUnit`]; see the module documentation.
pub struct Dump<'a>(pub &'a TranslationUnit);

impl TranslationUnit {
    /// The graph as deterministic text, one declaration per block.
    #[must_use]
    pub fn dump(&self) -> String {
        Dump(self).to_string()
    }
}

const fn answer(a: Answer) -> &'static str {
    match a {
        Answer::Yes => "yes",
        Answer::No => "no",
        Answer::Unresolved => "unresolved",
    }
}

/// Lower-case `snake_case` of a field-less enum's `Debug` name.
fn snake(v: impl fmt::Debug) -> String {
    let name = format!("{v:?}");
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn opt_decl(d: Option<DeclId>) -> String {
    d.map_or_else(|| String::from("-"), |d| format!("#{}", d.0))
}

fn path(files: &Files, id: crate::model::FileId) -> String {
    files.entries.get(id.index()).map_or_else(
        || format!("<file {}>", id.0),
        |entry| entry_path(files, entry),
    )
}

fn entry_path(files: &Files, entry: &crate::model::FileEntry) -> String {
    entry
        .prefix
        .and_then(|p| files.prefixes.get(p.index()))
        .map_or_else(
            || entry.path.clone(),
            |prefix| format!("<{}>/{}", snake(prefix.kind), entry.path),
        )
}

fn location(files: &Files, l: Option<Location>) -> String {
    l.map_or_else(
        || String::from("-"),
        |l| format!("{}:{}:{}", path(files, l.file), l.line, l.col),
    )
}

fn cv(c: Cv) -> String {
    let mut out = String::new();
    for (on, word) in [
        (c.is_const, "const "),
        (c.is_volatile, "volatile "),
        (c.is_restrict, "restrict "),
    ] {
        if on {
            out.push_str(word);
        }
    }
    if let Some(space) = c.address_space {
        let _ = write!(out, "address_space({space}) ");
    }
    out
}

fn template_arg(a: &TemplateArg) -> String {
    match a {
        TemplateArg::Type(t) => format!("t{}", t.0),
        TemplateArg::Integral { value, ty } => format!("{value} as t{}", ty.0),
        TemplateArg::NullPtr(t) => format!("nullptr as t{}", t.0),
        TemplateArg::Declaration { decl, address } => {
            format!("{}#{}", if *address { "&" } else { "" }, decl.0)
        }
        TemplateArg::Template { name, decl } => format!("template {name} {}", opt_decl(*decl)),
        TemplateArg::Opaque(s) => format!("opaque {s:?}"),
    }
}

fn template_args(args: &[TemplateArg]) -> String {
    let v: Vec<String> = args.iter().map(template_arg).collect();
    format!("<{}>", v.join(", "))
}

fn type_use(u: &TypeUse) -> String {
    format!(
        "t{} `{}`{}",
        u.ty.0,
        u.spelling,
        if u.invalid { " invalid" } else { "" }
    )
}

fn shape(s: &Shape) -> String {
    match s {
        Shape::Builtin { builtin, size_bits } => {
            let bits = size_bits.map(|b| format!(" {b} bits")).unwrap_or_default();
            format!("builtin {}{bits}", snake(builtin))
        }
        Shape::Named(n) => {
            let mut out = format!("named #{}", n.decl.0);
            if let Some(args) = &n.args {
                out.push_str(&template_args(args));
            }
            if n.defaults > 0 {
                let _ = write!(out, " defaults={}", n.defaults);
            }
            if let Some(a) = n.aliased {
                let _ = write!(out, " aliasing t{}", a.0);
            }
            out
        }
        Shape::Pointer(t) => format!("pointer to t{}", t.0),
        Shape::LvalueReference(t) => format!("lvalue reference to t{}", t.0),
        Shape::RvalueReference(t) => format!("rvalue reference to t{}", t.0),
        Shape::MemberPointer { pointee, class } => {
            format!("member pointer to t{} in {}", pointee.0, opt_decl(*class))
        }
        Shape::Array { element, size } => {
            let n = size.map(|n| format!("{n} ")).unwrap_or_default();
            format!("array of {n}t{}", element.0)
        }
        Shape::Function(f) => {
            let params: Vec<String> = f.params.iter().map(|p| format!("t{}", p.0)).collect();
            format!(
                "function ({}){} -> t{} {}{} ref={} exception={} noexcept={} cc={}",
                params.join(", "),
                if f.variadic { " ..." } else { "" },
                f.ret.0,
                cv(f.object_cv),
                if f.object_cv == Cv::default() {
                    ""
                } else {
                    "object"
                },
                snake(f.ref_qualifier),
                snake(f.exception),
                answer(f.noexcept),
                f.calling_convention
            )
        }
        Shape::Extension { kind, of } => format!("{} of t{}", snake(kind), of.0),
        Shape::Dependent(c) => format!("dependent {c}"),
        Shape::Unsupported(c) => format!("unsupported {c}"),
    }
}

impl Dump<'_> {
    fn header(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let tu = self.0;
        let t = tu.target();
        writeln!(f, "status {}", snake(tu.status()))?;
        writeln!(
            f,
            "target {} pointer={} long={} wchar={} long_double={} char_signed={} abi={} cplusplus={}",
            t.triple,
            t.pointer_bits,
            t.long_bits,
            t.wchar_bits,
            t.long_double_bits,
            answer(t.char_signed),
            snake(t.cxx_abi),
            t.cplusplus
        )?;
        for s in tu.selectors() {
            let decls: Vec<String> = s.decls.iter().map(|d| format!("#{}", d.0)).collect();
            write!(
                f,
                "selector {} {} [{}]",
                s.selector,
                snake(s.status),
                decls.join(", ")
            )?;
            if let Some(r) = &s.reason {
                write!(f, " because {r}")?;
            }
            writeln!(f)?;
        }
        for i in tu.instantiations() {
            writeln!(
                f,
                "instantiation {} {} type={} decl={}",
                i.spelling,
                snake(i.status),
                i.ty.map_or_else(|| String::from("-"), |t| format!("t{}", t.0)),
                opt_decl(i.decl)
            )?;
        }
        for c in tu.constants() {
            constant(f, c)?;
        }
        for m in tu.macros() {
            writeln!(
                f,
                "macro {}{} = {:?} at {}",
                m.name,
                if m.function_like.is_yes() { "()" } else { "" },
                m.tokens,
                location(tu.files(), m.location)
            )?;
        }
        Ok(())
    }

    fn files(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let tu = self.0;
        let files = tu.files();
        for (i, e) in files.entries.iter().enumerate() {
            writeln!(
                f,
                "file f{i} {} {}{}",
                entry_path(files, e),
                snake(e.origin),
                if e.system { " system" } else { "" }
            )?;
        }
        match tu.dependencies() {
            None => writeln!(f, "dependencies not requested"),
            Some(Dependencies::Paths(v)) => {
                let ids: Vec<String> = v.iter().map(|x| format!("f{}", x.0)).collect();
                writeln!(f, "dependencies paths [{}]", ids.join(", "))
            }
            Some(Dependencies::IncludeEdges(v)) => {
                writeln!(f, "dependencies include_edges")?;
                for e in v {
                    match e.included_from {
                        Some((from, line)) => {
                            writeln!(f, "  f{} from f{}:{line}", e.file.0, from.0)?;
                        }
                        None => writeln!(f, "  f{} from the request", e.file.0)?,
                    }
                }
                Ok(())
            }
        }
    }

    fn decl(&self, f: &mut Formatter<'_>, d: &Decl) -> fmt::Result {
        let tu = self.0;
        writeln!(f)?;
        writeln!(
            f,
            "decl #{} {} `{}`",
            d.id.0,
            entity_kind(&d.entity),
            d.display_name
        )?;
        if let Some(name) = tu.cpp_name(d.id) {
            writeln!(f, "  name {}", name.written())?;
        }
        if let Some(usr) = &d.usr {
            writeln!(f, "  usr {usr}")?;
        }
        writeln!(f, "  at {}", location(tu.files(), d.location))?;
        writeln!(
            f,
            "  parent {} access={} implicit={} invalid={}",
            opt_decl(d.parent),
            snake(d.access),
            answer(d.implicit),
            if d.invalid { "yes" } else { "no" }
        )?;
        let reasons: Vec<String> = d
            .inclusion
            .iter()
            .map(|i| {
                let from = i
                    .from
                    .map(|d| format!(" from #{}", d.0))
                    .unwrap_or_default();
                format!("{}{from}", snake(i.reason))
            })
            .collect();
        write!(f, "  because {}", reasons.join("; "))?;
        if d.more_inclusions > 0 {
            write!(f, " (+{} more)", d.more_inclusions)?;
        }
        writeln!(f)?;
        if !d.attributes.is_empty() {
            writeln!(f, "  attributes {}", d.attributes.join(", "))?;
        }
        if let Some(c) = &d.comment {
            writeln!(f, "  comment {c:?}")?;
        }
        entity(f, &d.entity)
    }

    fn types(&self, f: &mut Formatter<'_>) -> fmt::Result {
        writeln!(f)?;
        for t in self.0.types() {
            ty(f, t)?;
        }
        Ok(())
    }

    fn trailer(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let tu = self.0;
        writeln!(f)?;
        for s in tu.overload_sets() {
            let members: Vec<String> = s.members.iter().map(|m| format!("#{}", m.0)).collect();
            writeln!(
                f,
                "overload set s{} {} in {} [{}]",
                s.id.0,
                s.name,
                opt_decl(s.scope),
                members.join(", ")
            )?;
        }
        let invalid: Vec<String> = tu
            .invalid_decls()
            .iter()
            .map(|d| format!("#{}", d.0))
            .collect();
        writeln!(f, "invalid decls [{}]", invalid.join(", "))?;
        for d in tu.diagnostics() {
            write!(f, "diagnostic {} {}", snake(d.phase), d.render(tu.files()))?;
            match d.attribution {
                None => {}
                Some(Attribution::Instantiation(i)) => write!(f, " for instantiation {i}")?,
                Some(Attribution::Constant(i)) => write!(f, " for constant {i}")?,
                Some(Attribution::Decl(d)) => write!(f, " for {}", opt_decl(d))?,
            }
            writeln!(f)?;
        }
        let s = tu.sema_work();
        writeln!(
            f,
            "sema forced_implicit_members={} resolved_exception_specs={} completed_specializations={} passes={}",
            s.forced_implicit_members,
            s.resolved_exception_specs,
            s.completed_specializations,
            s.passes
        )
    }
}

impl Display for Dump<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.header(f)?;
        self.files(f)?;
        for d in self.0.decls() {
            self.decl(f, d)?;
        }
        self.types(f)?;
        self.trailer(f)
    }
}

fn entity(f: &mut Formatter<'_>, e: &Entity) -> fmt::Result {
    match e {
        Entity::Namespace(n) => writeln!(
            f,
            "  inline={} anonymous={}",
            answer(n.is_inline),
            answer(n.anonymous)
        ),
        Entity::Record(r) => record(f, r),
        Entity::Enum(en) => {
            writeln!(
                f,
                "  scoped={} complete={} underlying={}",
                answer(en.scoped),
                answer(en.complete),
                en.underlying
                    .map_or_else(|| String::from("-"), |t| format!("t{}", t.0))
            )?;
            for k in &en.enumerators {
                writeln!(f, "  enumerator {} = {}", k.name, k.value)?;
            }
            Ok(())
        }
        Entity::Alias(a) => writeln!(
            f,
            "  {} target=t{} canonical=t{}",
            snake(a.keyword),
            a.target.0,
            a.canonical.0
        ),
        Entity::Function(func) => function(f, func),
        Entity::ClassTemplate(c) => {
            for p in &c.params {
                writeln!(
                    f,
                    "  param {} {}{}",
                    snake(p.kind),
                    p.name,
                    if p.pack.is_yes() { "..." } else { "" }
                )?;
            }
            Ok(())
        }
        Entity::Variable(v) => writeln!(
            f,
            "  type {} constexpr={} value={}",
            type_use(&v.ty),
            answer(v.constexpr),
            v.value.as_deref().unwrap_or("-")
        ),
        Entity::Unsupported { clang_kind } => writeln!(f, "  clang kind {clang_kind}"),
    }
}

const fn entity_kind(e: &Entity) -> &'static str {
    match e {
        Entity::Namespace(_) => "namespace",
        Entity::Record(_) => "record",
        Entity::Enum(_) => "enum",
        Entity::Alias(_) => "alias",
        Entity::Function(_) => "function",
        Entity::ClassTemplate(_) => "class_template",
        Entity::Variable(_) => "variable",
        Entity::Unsupported { .. } => "unsupported",
    }
}

fn constant(f: &mut Formatter<'_>, c: &Constant) -> fmt::Result {
    write!(f, "constant {} {}", c.name, snake(c.status))?;
    if let Some(source) = c.source {
        write!(f, " from {}", snake(source))?;
    }
    if let (Some(v), Some(t)) = (&c.value, c.ty) {
        write!(f, " = {v} as t{}", t.0)?;
    }
    writeln!(f)
}

fn ty(f: &mut Formatter<'_>, t: &Type) -> fmt::Result {
    write!(f, "type t{} {}{}", t.id.0, cv(t.cv), shape(&t.shape))?;
    if t.canonical != t.id {
        write!(f, "; canonical t{}", t.canonical.0)?;
    }
    writeln!(f, "; `{}`", t.spelling)
}

fn record(f: &mut Formatter<'_>, r: &Record) -> fmt::Result {
    writeln!(
        f,
        "  {} complete={} redecls={} detail={} required={} completion={}",
        snake(r.tag),
        answer(r.complete),
        r.redecls,
        snake(r.detail),
        snake(r.required),
        snake(r.completion)
    )?;
    if let Some(l) = r.layout {
        writeln!(
            f,
            "  layout size={} align={} data_size={}",
            l.size, l.align, l.data_size
        )?;
    }
    let tr = r.traits;
    writeln!(
        f,
        "  traits abstract={} polymorphic={} trivially_copyable={} standard_layout={} aggregate={} final={} passed_in_registers={}",
        answer(tr.is_abstract),
        answer(tr.polymorphic),
        answer(tr.trivially_copyable),
        answer(tr.standard_layout),
        answer(tr.aggregate),
        answer(tr.is_final),
        answer(tr.passed_in_registers)
    )?;
    if r.implicit_members_declared {
        writeln!(f, "  implicit members declared")?;
    }
    if let Some(s) = &r.template {
        writeln!(
            f,
            "  specialization of #{}{} defaults={} {}",
            s.template.0,
            template_args(&s.args),
            s.defaults,
            snake(s.kind)
        )?;
    }
    record_members(f, r)
}

fn record_members(f: &mut Formatter<'_>, r: &Record) -> fmt::Result {
    for x in &r.fields {
        write!(
            f,
            "  field {} {} {}",
            x.name,
            type_use(&x.ty),
            snake(x.access)
        )?;
        if let Some(o) = x.offset_bits {
            write!(f, " offset_bits={o}")?;
        }
        if let Some(w) = x.bit_width {
            write!(f, " bit_width={w}")?;
        }
        writeln!(f, " mutable={}", answer(x.mutable))?;
    }
    for b in &r.bases {
        write!(
            f,
            "  base t{} {} {} virtual={}",
            b.ty.0,
            opt_decl(b.decl),
            snake(b.access),
            answer(b.is_virtual)
        )?;
        if let Some(o) = b.offset {
            write!(f, " offset={o}")?;
        }
        writeln!(f)?;
    }
    for m in &r.methods {
        writeln!(f, "  method #{}", m.0)?;
    }
    for n in &r.nested {
        writeln!(f, "  nested #{}", n.0)?;
    }
    for s in &r.static_fields {
        writeln!(
            f,
            "  static {} {} {}",
            s.name,
            type_use(&s.ty),
            snake(s.access)
        )?;
    }
    for t in &r.member_templates {
        writeln!(f, "  member template {t}")?;
    }
    for u in &r.using_members {
        writeln!(f, "  using {} #{} {}", u.name, u.target.0, snake(u.access))?;
    }
    for i in &r.inherited {
        write!(f, "  inherited {} ", i.name)?;
        match i.member {
            MemberRef::Field(n) => write!(f, "field {n}")?,
            MemberRef::StaticField(n) => write!(f, "static {n}")?,
            MemberRef::Enumerator { decl, index } => write!(f, "enumerator #{}.{index}", decl.0)?,
            MemberRef::Decl(d) => write!(f, "#{}", d.0)?,
        }
        write!(
            f,
            " of #{} {} {}",
            i.declaring_class.0,
            snake(i.access),
            snake(i.path)
        )?;
        if let Some(u) = i.using_in {
            write!(f, " in #{}", u.0)?;
        }
        writeln!(f, " {}", snake(i.state))?;
    }
    if let Some(s) = &r.special_members {
        special_members(f, s)?;
    }
    Ok(())
}

fn special_members(f: &mut Formatter<'_>, s: &SpecialMembers) -> fmt::Result {
    for (slot, x) in [
        ("default_constructor", &s.default_constructor),
        ("copy_constructor", &s.copy_constructor),
        ("move_constructor", &s.move_constructor),
        ("copy_assignment", &s.copy_assignment),
        ("move_assignment", &s.move_assignment),
        ("destructor", &s.destructor),
    ] {
        let decls: Vec<String> = x.decls.iter().map(|d| format!("#{}", d.0)).collect();
        writeln!(
            f,
            "  special {slot} {} deleted={} [{}]",
            snake(x.declared),
            answer(x.deleted),
            decls.join(", ")
        )?;
    }
    Ok(())
}

fn function(f: &mut Formatter<'_>, func: &Function) -> fmt::Result {
    writeln!(
        f,
        "  {} overload_set=s{} variadic={} deleted={} defaulted={} explicitly_defaulted={} constexpr={} consteval={} inline={} template_pattern={}",
        snake(func.role),
        func.overload_set.0,
        answer(func.variadic),
        answer(func.deleted),
        answer(func.defaulted),
        answer(func.explicitly_defaulted),
        answer(func.constexpr),
        answer(func.consteval),
        answer(func.inline),
        answer(func.template_pattern)
    )?;
    writeln!(f, "  returns {}", type_use(&func.ret))?;
    for p in &func.params {
        writeln!(
            f,
            "  param {} {} default={}",
            if p.name.is_empty() { "_" } else { &p.name },
            type_use(&p.ty),
            answer(p.has_default)
        )?;
    }
    let e = func.exception;
    writeln!(
        f,
        "  exception {} noexcept={} spec={}{}",
        snake(e.state),
        answer(e.noexcept),
        snake(e.kind),
        if e.resolved_by_sema {
            " resolved_by_sema"
        } else {
            ""
        }
    )?;
    if let Some(args) = &func.template_args {
        writeln!(
            f,
            "  template args {} defaults={}",
            template_args(args),
            func.template_defaults
        )?;
    }
    if let Some(m) = &func.method {
        let overrides: Vec<String> = m.overrides.iter().map(|o| format!("#{}", o.0)).collect();
        writeln!(
            f,
            "  method const={} volatile={} ref={} static={} virtual={} pure={} trivial={} explicit={} special={} overrides=[{}]",
            answer(m.is_const),
            answer(m.is_volatile),
            snake(m.ref_qualifier),
            answer(m.is_static),
            answer(m.is_virtual),
            answer(m.pure),
            answer(m.trivial),
            answer(m.explicit),
            m.special.map_or_else(|| String::from("-"), snake),
            overrides.join(", ")
        )?;
    }
    Ok(())
}
