// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The header facts the engine read from bindgen and its parse callbacks,
//! written where [`AUTOCXX_CLANG_PARITY`] names a file, so that another
//! producer of the same facts can be compared with them.
//!
//! Each line is written by [`record`]: the site, the kind of record as the
//! verdict and one JSON object as the text. An `input` record holds the
//! header text and the clang arguments bindgen parsed and the names the
//! directives select; the `entity` and `special_members` records after it on
//! the same thread carry its `unit`. Types are trees of the C++ structure
//! the bindgen type stands for, named types by their C++ qualified name.
//! Nothing is done, and nothing is computed, when the variable is not set.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use quote::ToTokens;
use serde_json::{json, Map, Value};
use syn::{GenericArgument, Item, ItemMod, PathArguments, ReturnType, Type};

use super::api::{
    is_this, Api, ApiName, EnumShape, FuncToConvert, NullPhase, SpecialName, StructDetails,
};
use super::apivec::ApiVec;
use super::clang_type_text::record;
use crate::parse_callbacks::ParseCallbackResults;
use crate::types::QualifiedName;

/// Names a file to append the engine's header facts to: see the module.
pub const AUTOCXX_CLANG_PARITY: &str = "AUTOCXX_CLANG_PARITY";

/// What bindgen was asked to parse, for [`observe_input`].
pub struct Input<'a> {
    pub header_name: &'a str,
    pub header: &'a str,
    pub args: Vec<String>,
    pub select: Vec<String>,
    /// What `block!` keeps out.
    pub blocked: Vec<String>,
    /// No directive narrowed the allowlist.
    pub generate_all: bool,
    pub include_dirs: &'a [PathBuf],
}

thread_local! {
    /// The unit the records written on this thread belong to, and the C++
    /// name of each class it reported, by its bindgen name.
    static UNIT: RefCell<Option<Unit>> = const { RefCell::new(None) };
}

struct Unit {
    id: String,
    classes: Vec<(QualifiedName, String)>,
    includes: Vec<String>,
}

fn path() -> Option<&'static Path> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var_os(AUTOCXX_CLANG_PARITY).map(PathBuf::from))
        .as_deref()
}

/// Whether [`AUTOCXX_CLANG_PARITY`] names a file.
pub fn enabled() -> bool {
    path().is_some()
}

#[track_caller]
fn write(kind: &str, mut text: Map<String, Value>) {
    let Some(path) = path() else {
        return;
    };
    let unit = UNIT.with_borrow(|unit| unit.as_ref().map(|u| u.id.clone()));
    text.insert("unit".into(), unit.map_or(Value::Null, Value::String));
    let site = std::panic::Location::caller().to_string();
    record(
        path,
        AUTOCXX_CLANG_PARITY,
        &site,
        kind,
        &Value::Object(text).to_string(),
    );
}

/// Starts a unit on this thread, before bindgen parses for it.
pub fn begin_unit() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !enabled() {
        return;
    }
    let id = format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    UNIT.set(Some(Unit {
        id,
        classes: Vec::new(),
        includes: Vec::new(),
    }));
}

/// Notes a file bindgen's parse read for the current unit.
pub fn observe_include(file: &str) {
    if !enabled() {
        return;
    }
    UNIT.with_borrow_mut(|unit| {
        if let Some(unit) = unit {
            unit.includes.push(file.to_string());
        }
    });
}

/// Writes what bindgen parsed for the current unit. Each file the parse read
/// from one of `include_dirs` is written with its contents, since a build may
/// remove it once generation is done.
#[track_caller]
pub fn observe_input(input: &Input<'_>) {
    if !enabled() {
        return;
    }
    let includes = UNIT.with_borrow(|unit| unit.as_ref().map(|u| u.includes.clone()));
    let files: Vec<Value> = includes
        .unwrap_or_default()
        .iter()
        .filter(|file| {
            input
                .include_dirs
                .iter()
                .any(|dir| Path::new(file).starts_with(dir))
        })
        .filter_map(|file| {
            let contents = std::fs::read_to_string(file).ok()?;
            Some(json!({ "name": file, "contents": contents }))
        })
        .collect();
    let Value::Object(text) = json!({
        "header_name": input.header_name,
        "header": input.header,
        "args": input.args,
        "select": input.select,
        "blocked": input.blocked,
        "generate_all": input.generate_all,
        "files": files,
    }) else {
        return;
    };
    write("input", text);
}

/// Writes one `entity` record for each item the parse phase made.
pub fn observe_parsed(
    apis: &ApiVec<NullPhase>,
    results: &ParseCallbackResults,
    bindgen_mod: &ItemMod,
) {
    if !enabled() {
        return;
    }
    let names = Names { results };
    for api in apis.iter() {
        let Some(mut text) = entity(api, &names, bindgen_mod) else {
            continue;
        };
        text.insert("rust".into(), api.name().to_cpp_name().into());
        write("entity", text);
    }
}

/// Writes what the special member analysis found for the class bindgen
/// names `class`.
pub fn observe_special_members(class: &QualifiedName, found: Map<String, Value>) {
    if !enabled() {
        return;
    }
    let cpp = UNIT.with_borrow(|unit| {
        unit.as_ref().and_then(|u| {
            u.classes
                .iter()
                .find(|(name, _)| name == class)
                .map(|(_, cpp)| cpp.clone())
        })
    });
    let mut text = found;
    text.insert(
        "cpp".into(),
        cpp.unwrap_or_else(|| class.to_cpp_name()).into(),
    );
    write("special_members", text);
}

/// One name a class has, or does not have, through its bases, as the
/// engine's lookup answers.
pub struct InheritedRow {
    pub name: String,
    /// `visible`, `hidden` or `ambiguous`.
    pub state: &'static str,
    /// The class lookup found it in.
    pub from: Option<QualifiedName>,
    /// `direct`, `indirect` or `using`.
    pub path: Option<&'static str>,
    /// For a using-declaration, the access it gives the name.
    pub access: Option<String>,
}

/// Writes one `inherited` record for each of `rows`.
pub fn observe_inherited(
    results: &ParseCallbackResults,
    class: &QualifiedName,
    rows: &[InheritedRow],
) {
    if !enabled() {
        return;
    }
    let names = Names { results };
    let cpp = names.cpp(class);
    for row in rows {
        let Value::Object(text) = json!({
            "cpp": cpp,
            "name": row.name,
            "state": row.state,
            "from": row.from.as_ref().map(|f| names.cpp(f)),
            "path": row.path,
            "access": row.access,
        }) else {
            continue;
        };
        write("inherited", text);
    }
}

struct Names<'a> {
    results: &'a ParseCallbackResults,
}

impl Names<'_> {
    /// The C++ qualified name of what bindgen names `name`.
    fn cpp(&self, name: &QualifiedName) -> String {
        let spellings = self.results.namespace_spellings();
        let namespace = spellings.cpp_path(name.get_namespace());
        let item = self.results.get_original_name(name).map_or_else(
            || name.get_final_item().to_string(),
            |cpp| cpp.for_original_name_map().to_string(),
        );
        if namespace.is_empty() {
            item
        } else {
            format!("{namespace}::{item}")
        }
    }

    fn api(&self, name: &ApiName) -> String {
        let spellings = self.results.namespace_spellings();
        let namespace = spellings.cpp_path(name.name.get_namespace());
        let item = name.cpp_name_if_present().map_or_else(
            || self.cpp(&name.name),
            |cpp| {
                let item = cpp.for_original_name_map();
                if namespace.is_empty() {
                    item.to_string()
                } else {
                    format!("{namespace}::{item}")
                }
            },
        );
        item
    }

    fn ty(&self, ty: &Type) -> Value {
        match ty {
            Type::Ptr(p) => {
                let mut to = self.ty(&p.elem);
                if matches!(p.mutability, syn::PointerMutability::Const(_)) {
                    qualify(&mut to, "const");
                }
                json!({ "ptr": to })
            }
            Type::Reference(r) => {
                let mut to = self.ty(&r.elem);
                if r.mutability.is_none() {
                    qualify(&mut to, "const");
                }
                json!({ "lref": to })
            }
            Type::Array(a) => json!({
                "array": self.ty(&a.elem),
                "len": a.len.to_token_stream().to_string(),
            }),
            Type::Tuple(t) if t.elems.is_empty() => json!({ "builtin": "void" }),
            Type::FnPtr(f) => {
                let params: Vec<Value> = f.inputs.iter().map(|arg| self.ty(&arg.ty)).collect();
                json!({ "fn": {
                    "params": params,
                    "ret": self.ret(&f.output),
                    "variadic": f.variadic.is_some(),
                } })
            }
            Type::Path(p) if p.qself.is_none() => self.path(p),
            other => json!({ "text": other.to_token_stream().to_string() }),
        }
    }

    fn ret(&self, ret: &ReturnType) -> Value {
        match ret {
            ReturnType::Default => json!({ "builtin": "void" }),
            ReturnType::Type(_, ty) => self.ty(ty),
        }
    }

    fn path(&self, p: &syn::TypePath) -> Value {
        let Some(last) = p.path.segments.last() else {
            return json!({ "text": p.to_token_stream().to_string() });
        };
        let args: Vec<&Type> = match &last.arguments {
            PathArguments::AngleBracketed(a) => a
                .args
                .iter()
                .filter_map(|arg| match arg {
                    GenericArgument::Type(t) => Some(t),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let ident = last.ident.to_string();
        let first = args.first().copied();
        match (ident.as_str(), first) {
            ("__bindgen_marker_Reference", Some(inner)) => json!({ "lref": self.pointee(inner) }),
            ("__bindgen_marker_RValueReference", Some(inner)) => {
                json!({ "rref": self.pointee(inner) })
            }
            ("__bindgen_marker_Const", Some(inner)) => {
                let mut v = self.ty(inner);
                qualify(&mut v, "const");
                v
            }
            ("__bindgen_marker_Volatile", Some(inner)) => {
                let mut v = self.ty(inner);
                qualify(&mut v, "volatile");
                v
            }
            (
                "__bindgen_marker_Opaque"
                | "__bindgen_marker_CppName"
                | "__bindgen_marker_StdArray"
                | "Option",
                Some(inner),
            ) => self.ty(inner),
            ("__bindgen_marker_LongDouble", _) => json!({ "builtin": "long_double" }),
            ("__bindgen_marker_Float128", _) => json!({ "builtin": "float128" }),
            ("__bindgen_marker_NullPtr", _) => json!({ "builtin": "nullptr" }),
            ("__bindgen_marker_DataMemberPointer", _) => {
                json!({ "text": p.to_token_stream().to_string() })
            }
            _ => {
                let rooted = p
                    .path
                    .segments
                    .first()
                    .is_some_and(|s| s.ident == "root" || s.ident == "output");
                if rooted {
                    let name = QualifiedName::from_type_path(p);
                    let mut v = Map::new();
                    v.insert("named".into(), self.cpp(&name).into());
                    if !args.is_empty() {
                        v.insert(
                            "args".into(),
                            args.iter().map(|a| self.ty(a)).collect::<Vec<_>>().into(),
                        );
                    }
                    Value::Object(v)
                } else {
                    json!({ "builtin": ident })
                }
            }
        }
    }

    /// The type a reference marker's `*const T` or `*mut T` points to.
    fn pointee(&self, ty: &Type) -> Value {
        match ty {
            Type::Ptr(p) => {
                let mut to = self.ty(&p.elem);
                if matches!(p.mutability, syn::PointerMutability::Const(_)) {
                    qualify(&mut to, "const");
                }
                to
            }
            other => self.ty(other),
        }
    }
}

fn qualify(v: &mut Value, qualifier: &str) {
    if let Value::Object(map) = v {
        map.insert(qualifier.into(), true.into());
    }
}

fn debug(v: impl std::fmt::Debug) -> Value {
    format!("{v:?}").into()
}

fn entity(
    api: &Api<NullPhase>,
    names: &Names<'_>,
    bindgen_mod: &ItemMod,
) -> Option<Map<String, Value>> {
    let (kind, mut facts) = match api {
        Api::Function { name, fun, .. } => ("function", function(name, fun, names)),
        Api::Struct { name, details, .. } => {
            let cpp = names.api(name);
            UNIT.with_borrow_mut(|unit| {
                if let Some(unit) = unit {
                    unit.classes.push((name.name.clone(), cpp.clone()));
                }
            });
            ("record", structure(name, details, names, cpp))
        }
        Api::Enum { name, item } => {
            let mut facts = Map::new();
            facts.insert("cpp".into(), names.api(name).into());
            facts.insert("underlying".into(), debug(item.underlying));
            facts.insert(
                "scoped".into(),
                names.results.is_scoped_enum(&name.name).into(),
            );
            let enumerators = match &item.shape {
                EnumShape::Rust(e) => e
                    .variants
                    .iter()
                    .map(|v| {
                        json!({
                            "name": v.ident.to_string(),
                            "value": v.discriminant.as_ref().map(|(_, e)| e.to_token_stream().to_string()),
                        })
                    })
                    .collect(),
                EnumShape::Newtype { item, .. } => newtype_values(bindgen_mod, name, &item.ident),
            };
            facts.insert("enumerators".into(), Value::Array(enumerators));
            ("enum", facts)
        }
        Api::Typedef { name, .. } => ("typedef", named(names.api(name))),
        Api::ForwardDeclaration { name, .. } => ("forward", named(names.api(name))),
        Api::OpaqueTypedef { name, .. } => ("opaque", named(names.api(name))),
        Api::ConcreteType {
            name,
            cpp_definition,
            ..
        } => {
            let mut facts = named(names.api(name));
            facts.insert("spelling".into(), cpp_definition.clone().into());
            ("concrete", facts)
        }
        Api::Const { name, .. } => ("constant", named(names.api(name))),
        Api::Static { name, .. } => ("variable", named(names.api(name))),
        Api::IgnoredItem { name, err, .. } => {
            let mut facts = named(names.api(name));
            facts.insert("why".into(), err.to_string().into());
            ("ignored", facts)
        }
        _ => return None,
    };
    facts.insert("kind".into(), kind.into());
    Some(facts)
}

fn named(cpp: String) -> Map<String, Value> {
    let mut facts = Map::new();
    facts.insert("cpp".into(), cpp.into());
    facts
}

fn function(name: &ApiName, fun: &FuncToConvert, names: &Names<'_>) -> Map<String, Value> {
    let mut receiver = None;
    let mut params = Vec::new();
    for arg in &fun.inputs {
        let syn::FnArg::Typed(pt) = &arg.0 else {
            continue;
        };
        if is_this(&arg.0) {
            receiver = Some(&*pt.ty);
        } else {
            params.push(names.ty(&pt.ty));
        }
    }
    let class = receiver
        .and_then(|ty| match ty {
            Type::Ptr(p) => match &*p.elem {
                Type::Path(path) => Some((
                    QualifiedName::from_type_path(path),
                    matches!(p.mutability, syn::PointerMutability::Const(_)),
                )),
                _ => None,
            },
            _ => None,
        })
        .map(|(name, is_const)| (names.cpp(&name), is_const));
    let static_class = fun.self_ty.as_ref().map(|name| names.cpp(name));
    let item = match &fun.facts.special_name {
        Some(SpecialName::Conversion(target)) => format!("operator {}", target.canonical),
        Some(SpecialName::Call) => "operator()".into(),
        Some(SpecialName::Operator(operator)) => operator.cpp_name().into(),
        None => fun.original_name.as_ref().map_or_else(
            || fun.ident.to_string(),
            |cpp| cpp.for_original_name_map().to_string(),
        ),
    };
    let scope = class
        .as_ref()
        .map(|(c, _)| c.clone())
        .or_else(|| static_class.clone())
        .or_else(|| {
            let ns = names
                .results
                .namespace_spellings()
                .cpp_path(name.name.get_namespace());
            (!ns.is_empty()).then_some(ns)
        });
    let cpp = scope
        .as_ref()
        .map_or_else(|| item.clone(), |s| format!("{s}::{item}"));
    let facts = &fun.facts;
    let mut out = Map::new();
    out.insert("cpp".into(), cpp.into());
    out.insert(
        "class".into(),
        scope
            .filter(|_| class.is_some() || static_class.is_some())
            .into(),
    );
    out.insert("params".into(), params.into());
    out.insert("ret".into(), names.ret(&fun.output));
    out.insert("variadic".into(), fun.variadic.into());
    out.insert(
        "const".into(),
        class.as_ref().is_some_and(|(_, c)| *c).into(),
    );
    out.insert("volatile".into(), facts.object.is_volatile.into());
    out.insert("ref_qualifier".into(), debug(facts.object.ref_qualifier));
    out.insert("access".into(), debug(facts.cpp_vis));
    out.insert("virtualness".into(), facts.virtualness.map(debug).into());
    out.insert("special".into(), facts.special_member.map(debug).into());
    out.insert("method_kind".into(), facts.method_kind.map(debug).into());
    out.insert(
        "deleted_or_defaulted".into(),
        facts.is_deleted.map(debug).into(),
    );
    out.insert("exception".into(), debug(facts.exception_specification));
    out.insert(
        "calling_convention".into(),
        debug(&facts.calling_convention),
    );
    out.insert("is_final".into(), facts.is_final.into());
    out.insert("consteval".into(), facts.is_consteval.into());
    out.insert(
        "defaulted_parameters".into(),
        facts.defaulted_parameters.into(),
    );
    out
}

fn structure(
    name: &ApiName,
    details: &StructDetails,
    names: &Names<'_>,
    cpp: String,
) -> Map<String, Value> {
    let results = names.results;
    let members = results.data_members(&name.name).unwrap_or_default();
    let fields: Vec<Value> = details
        .item
        .fields
        .iter()
        .filter_map(|f| {
            let ident = f.ident.as_ref()?.to_string();
            let member = members
                .iter()
                .find(|m| m.name.as_deref() == Some(ident.as_str()));
            Some(json!({
                "name": member.and_then(|m| m.cpp_name.clone()).unwrap_or_else(|| ident.clone()),
                "rust": ident,
                "type": names.ty(&f.ty),
                "public": member.map(|m| m.is_public),
            }))
        })
        .collect();
    let bases = results.get_bases(&name.name).map(|bases| {
        json!({
            "named": bases.named.iter().map(|b| json!({
                "cpp": names.cpp(&b.name),
                "public": b.is_public,
                "virtual": b.is_virtual,
            })).collect::<Vec<_>>(),
            "instantiations": bases.instantiations.iter().map(|b| json!({
                "spelling": b.spelling,
                "public": b.is_public,
                "virtual": b.is_virtual,
            })).collect::<Vec<_>>(),
            "count": bases.count,
        })
    });
    let layout = details.layout.or_else(|| results.get_layout(&name.name));
    let mut out = Map::new();
    out.insert("cpp".into(), cpp.into());
    out.insert(
        "class_key".into(),
        results.get_class_key(&name.name).map(debug).into(),
    );
    out.insert("size".into(), layout.map(|l| l.size).into());
    out.insert("align".into(), layout.map(|l| l.align).into());
    out.insert(
        "abstract".into(),
        results.is_abstract_class(&name.name).into(),
    );
    out.insert("final".into(), results.is_final_class(&name.name).into());
    out.insert("fields".into(), fields.into());
    out.insert("bases".into(), bases.into());
    out
}

/// The values of a newtype enum's constants, from the `impl` blocks bindgen
/// wrote beside it: `pub const A: E = E(1);`.
fn newtype_values(bindgen_mod: &ItemMod, name: &ApiName, ident: &syn::Ident) -> Vec<Value> {
    let mut module = bindgen_mod;
    let path = std::iter::once("root").chain(name.name.get_namespace().iter());
    // The bindgen mod holds `root` and every namespace as a module.
    let mut items: &[Item] = module
        .content
        .as_ref()
        .map_or(&[], |(_, items)| items.as_slice());
    let mut lost = false;
    for segment in path {
        let found = items.iter().find_map(|item| match item {
            Item::Mod(m) if m.ident == segment => Some(m),
            _ => None,
        });
        if let Some(m) = found {
            module = m;
            items = module
                .content
                .as_ref()
                .map_or(&[], |(_, items)| items.as_slice());
        } else {
            lost = true;
            break;
        }
    }
    if lost {
        return Vec::new();
    }
    items
        .iter()
        .filter_map(|item| match item {
            Item::Impl(i) if matches!(&*i.self_ty, Type::Path(p) if p.path.is_ident(ident)) => {
                Some(i)
            }
            _ => None,
        })
        .flat_map(|i| i.items.iter())
        .filter_map(|item| match item {
            syn::ImplItem::Const(c) => {
                let value = match &c.expr {
                    syn::Expr::Call(call) => {
                        call.args.first().map(|a| a.to_token_stream().to_string())
                    }
                    other => Some(other.to_token_stream().to_string()),
                };
                Some(json!({ "name": c.ident.to_string(), "value": value }))
            }
            _ => None,
        })
        .collect()
}
