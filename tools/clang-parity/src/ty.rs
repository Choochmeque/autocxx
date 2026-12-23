// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The form both producers' types are compared in: canonical C++ structure,
//! fundamental types by kind and width, named types by qualified name.

use std::fmt;

use serde_json::Value;

/// One level of a type with its qualifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ty {
    pub is_const: bool,
    pub is_volatile: bool,
    pub shape: Shape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// `void`, `bool`, `char`, `i32`, `u64`, `f64`, `wchar`, `char16`, ...
    Builtin(String),
    Named {
        name: String,
        args: Vec<Ty>,
    },
    Pointer(Box<Ty>),
    LvalueReference(Box<Ty>),
    RvalueReference(Box<Ty>),
    Array(Box<Ty>, Option<u64>),
    Function {
        params: Vec<Ty>,
        ret: Box<Ty>,
        variadic: bool,
    },
    /// What neither side models, as that side wrote it.
    Opaque(String),
}

impl Ty {
    #[must_use]
    pub const fn new(shape: Shape) -> Self {
        Self {
            is_const: false,
            is_volatile: false,
            shape,
        }
    }

    #[must_use]
    pub fn builtin(name: &str) -> Self {
        Self::new(Shape::Builtin(name.to_string()))
    }

    /// Without the qualifiers of the outermost level, which are no part of a
    /// function's type when they are on a parameter.
    #[must_use]
    pub const fn unqualified(mut self) -> Self {
        self.is_const = false;
        self.is_volatile = false;
        self
    }

    /// Applies `f` to every named type, innermost first.
    #[must_use]
    pub fn map_named(self, f: &mut impl FnMut(String, Vec<Self>) -> Self) -> Self {
        let Self {
            is_const,
            is_volatile,
            shape,
        } = self;
        let mapped = match shape {
            Shape::Named { name, args } => {
                let args = args.into_iter().map(|a| a.map_named(f)).collect();
                let mut t = f(name, args);
                t.is_const |= is_const;
                t.is_volatile |= is_volatile;
                return t;
            }
            Shape::Pointer(t) => Shape::Pointer(Box::new(t.map_named(f))),
            Shape::LvalueReference(t) => Shape::LvalueReference(Box::new(t.map_named(f))),
            Shape::RvalueReference(t) => Shape::RvalueReference(Box::new(t.map_named(f))),
            Shape::Array(t, n) => Shape::Array(Box::new(t.map_named(f)), n),
            Shape::Function {
                params,
                ret,
                variadic,
            } => Shape::Function {
                params: params.into_iter().map(|p| p.map_named(f)).collect(),
                ret: Box::new(ret.map_named(f)),
                variadic,
            },
            other @ (Shape::Builtin(_) | Shape::Opaque(_)) => other,
        };
        Self {
            is_const,
            is_volatile,
            shape: mapped,
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_const {
            f.write_str("const ")?;
        }
        if self.is_volatile {
            f.write_str("volatile ")?;
        }
        match &self.shape {
            Shape::Builtin(b) => f.write_str(b),
            Shape::Named { name, args } => {
                f.write_str(name)?;
                if !args.is_empty() {
                    f.write_str("<")?;
                    write_list(f, args)?;
                    f.write_str(">")?;
                }
                Ok(())
            }
            Shape::Pointer(t) => write!(f, "*({t})"),
            Shape::LvalueReference(t) => write!(f, "&({t})"),
            Shape::RvalueReference(t) => write!(f, "&&({t})"),
            Shape::Array(t, Some(n)) => write!(f, "[{t}; {n}]"),
            Shape::Array(t, None) => write!(f, "[{t}]"),
            Shape::Function {
                params,
                ret,
                variadic,
            } => {
                f.write_str("fn(")?;
                write_list(f, params)?;
                if *variadic {
                    f.write_str(", ...")?;
                }
                write!(f, ") -> {ret}")
            }
            Shape::Opaque(text) => write!(f, "?{text}"),
        }
    }
}

fn write_list(f: &mut fmt::Formatter<'_>, list: &[Ty]) -> fmt::Result {
    for (i, t) in list.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{t}")?;
    }
    Ok(())
}

/// The widths the target gives the types whose width varies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Widths {
    pub pointer: u32,
    pub long: u32,
}

/// A fundamental type as the engine's records name it (bindgen's Rust
/// spelling), in the comparison form.
#[must_use]
pub fn engine_builtin(name: &str, widths: Widths) -> String {
    let fixed = match name {
        "c_char" => "char",
        "c_schar" => "i8",
        "c_uchar" => "u8",
        "c_short" => "i16",
        "c_ushort" => "u16",
        "c_int" => "i32",
        "c_uint" => "u32",
        "c_longlong" => "i64",
        "c_ulonglong" => "u64",
        "c_float" => "f32",
        "c_double" => "f64",
        "c_void" => "void",
        "c_long" => return format!("i{}", widths.long),
        "c_ulong" => return format!("u{}", widths.long),
        "isize" => return format!("i{}", widths.pointer),
        "usize" => return format!("u{}", widths.pointer),
        "bindgen_cwchar_t" => "wchar",
        "bindgen_cchar16_t" => "char16",
        "bindgen_cchar32_t" => "char32",
        "bindgen_cchar8_t" => "char8",
        other => other,
    };
    fixed.to_string()
}

/// A type tree from an engine record.
///
/// # Errors
///
/// Returns the JSON that has no type's shape.
pub fn from_engine(v: &Value, widths: Widths) -> Result<Ty, String> {
    let Value::Object(map) = v else {
        return Err(v.to_string());
    };
    let flag = |k: &str| map.get(k).and_then(Value::as_bool).unwrap_or(false);
    let boxed = |k: &str| -> Result<Option<Box<Ty>>, String> {
        map.get(k)
            .map(|t| from_engine(t, widths).map(Box::new))
            .transpose()
    };
    let shape = if let Some(b) = map.get("builtin").and_then(Value::as_str) {
        Shape::Builtin(engine_builtin(b, widths))
    } else if let Some(name) = map.get("named").and_then(Value::as_str) {
        let args = map
            .get("args")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|t| from_engine(t, widths)).collect())
            .transpose()?
            .unwrap_or_default();
        Shape::Named {
            name: name.to_string(),
            args,
        }
    } else if let Some(t) = boxed("ptr")? {
        Shape::Pointer(t)
    } else if let Some(t) = boxed("lref")? {
        Shape::LvalueReference(t)
    } else if let Some(t) = boxed("rref")? {
        Shape::RvalueReference(t)
    } else if let Some(t) = boxed("array")? {
        let len = map
            .get("len")
            .and_then(Value::as_str)
            .and_then(|l| l.trim_end_matches("usize").trim().parse().ok());
        Shape::Array(t, len)
    } else if let Some(Value::Object(fun)) = map.get("fn") {
        let params = fun
            .get("params")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|t| from_engine(t, widths)).collect())
            .transpose()?
            .unwrap_or_default();
        let ret = fun
            .get("ret")
            .map_or_else(|| Ok(Ty::builtin("void")), |t| from_engine(t, widths))?;
        Shape::Function {
            params,
            ret: Box::new(ret),
            variadic: fun
                .get("variadic")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    } else if let Some(text) = map.get("text").and_then(Value::as_str) {
        Shape::Opaque(text.to_string())
    } else {
        return Err(v.to_string());
    };
    Ok(Ty {
        is_const: flag("const"),
        is_volatile: flag("volatile"),
        shape,
    })
}

/// A fundamental type by its C++ keywords, `unsigned int`, in the
/// comparison form; `None` for words that name no fundamental type.
fn cpp_builtin(words: &[&str], widths: Widths) -> Option<String> {
    let name = match words.join(" ").as_str() {
        "void" => "void",
        "bool" => "bool",
        "char" => "char",
        "signed char" => "i8",
        "unsigned char" => "u8",
        "short" | "short int" | "signed short" => "i16",
        "unsigned short" | "unsigned short int" => "u16",
        "int" | "signed" | "signed int" => "i32",
        "unsigned" | "unsigned int" => "u32",
        "long long" | "long long int" => "i64",
        "unsigned long long" | "unsigned long long int" => "u64",
        "__int128" => "i128",
        "unsigned __int128" => "u128",
        "float" => "f32",
        "double" => "f64",
        "long double" => "long_double",
        "wchar_t" => "wchar",
        "char8_t" => "char8",
        "char16_t" => "char16",
        "char32_t" => "char32",
        "long" | "long int" => return Some(format!("i{}", widths.long)),
        "unsigned long" | "unsigned long int" => return Some(format!("u{}", widths.long)),
        _ => return None,
    };
    Some(name.to_string())
}

/// A type as Clang spells a canonical type, `ns::T<unsigned int, 3> *`, in
/// the comparison form; what this does not read stays text.
#[must_use]
pub fn from_cpp_spelling(text: &str, widths: Widths) -> Ty {
    let tokens = cpp_tokens(text);
    let mut at = 0;
    match spelled_type(&tokens, &mut at, widths) {
        Some(t) if at == tokens.len() => t,
        _ => Ty::new(Shape::Opaque(text.trim().to_string())),
    }
}

fn cpp_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' || (c == '-' && word.is_empty()) {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        match c {
            ':' if chars.peek() == Some(&':') => {
                chars.next();
                out.push("::".into());
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                out.push("&&".into());
            }
            c if c.is_whitespace() => {}
            c => out.push(c.to_string()),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn spelled_type(tokens: &[String], at: &mut usize, widths: Widths) -> Option<Ty> {
    let mut is_const = false;
    let mut is_volatile = false;
    let mut words: Vec<&str> = Vec::new();
    let mut named: Option<Shape> = None;
    while let Some(t) = tokens.get(*at) {
        match t.as_str() {
            "const" => is_const = true,
            "volatile" => is_volatile = true,
            "struct" | "class" | "union" | "enum" | "::" => {}
            w if named.is_none() && cpp_builtin(&[w], widths).is_some() => words.push(w),
            w if named.is_none()
                && words.is_empty()
                && w.starts_with(|c: char| c.is_alphabetic() || c == '_') =>
            {
                named = Some(spelled_name(tokens, at, widths)?);
                continue;
            }
            _ => break,
        }
        *at += 1;
    }
    let shape = match named {
        Some(shape) => shape,
        None => Shape::Builtin(cpp_builtin(&words, widths)?),
    };
    let mut ty = Ty {
        is_const,
        is_volatile,
        shape,
    };
    while let Some(t) = tokens.get(*at) {
        match t.as_str() {
            "*" => ty = Ty::new(Shape::Pointer(Box::new(ty))),
            "&" => ty = Ty::new(Shape::LvalueReference(Box::new(ty))),
            "&&" => ty = Ty::new(Shape::RvalueReference(Box::new(ty))),
            "const" => ty.is_const = true,
            "volatile" => ty.is_volatile = true,
            _ => break,
        }
        *at += 1;
    }
    Some(ty)
}

/// A qualified name with the template arguments of its last part.
fn spelled_name(tokens: &[String], at: &mut usize, widths: Widths) -> Option<Shape> {
    let mut name = String::new();
    loop {
        name.push_str(tokens.get(*at)?);
        *at += 1;
        let mut args = Vec::new();
        if tokens.get(*at).map(String::as_str) == Some("<") {
            *at += 1;
            while tokens.get(*at).map(String::as_str) != Some(">") {
                let arg = tokens.get(*at)?;
                if arg.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                    let digits = arg.trim_end_matches(|c: char| c.is_ascii_alphabetic());
                    args.push(Ty::new(Shape::Opaque(digits.to_string())));
                    *at += 1;
                } else {
                    args.push(spelled_type(tokens, at, widths)?);
                }
                if tokens.get(*at).map(String::as_str) == Some(",") {
                    *at += 1;
                }
            }
            *at += 1;
        }
        if tokens.get(*at).map(String::as_str) == Some("::") {
            *at += 1;
            if !args.is_empty() {
                let rendered: Vec<String> = args.iter().map(ToString::to_string).collect();
                name.push('<');
                name.push_str(&rendered.join(", "));
                name.push('>');
            }
            name.push_str("::");
            continue;
        }
        return Some(Shape::Named { name, args });
    }
}

/// The comparison form of a function pointer the engine reads as
/// `Option<fn>`: a pointer to the function.
#[must_use]
pub fn engine_function_pointers(t: Ty) -> Ty {
    let Ty {
        is_const,
        is_volatile,
        shape,
    } = t;
    let shape = match shape {
        Shape::Function {
            params,
            ret,
            variadic,
        } => Shape::Pointer(Box::new(Ty::new(Shape::Function {
            params: params.into_iter().map(engine_function_pointers).collect(),
            ret: Box::new(engine_function_pointers(*ret)),
            variadic,
        }))),
        Shape::Pointer(t) => Shape::Pointer(Box::new(match t.shape {
            Shape::Function { .. } => *t,
            _ => engine_function_pointers(*t),
        })),
        Shape::LvalueReference(t) => Shape::LvalueReference(Box::new(engine_function_pointers(*t))),
        Shape::RvalueReference(t) => Shape::RvalueReference(Box::new(engine_function_pointers(*t))),
        Shape::Array(t, n) => Shape::Array(Box::new(engine_function_pointers(*t)), n),
        Shape::Named { name, args } => Shape::Named {
            name,
            args: args.into_iter().map(engine_function_pointers).collect(),
        },
        other @ (Shape::Builtin(_) | Shape::Opaque(_)) => other,
    };
    Ty {
        is_const,
        is_volatile,
        shape,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        engine_builtin, engine_function_pointers, from_cpp_spelling, from_engine, Shape, Ty, Widths,
    };
    use serde_json::json;

    const LP64: Widths = Widths {
        pointer: 64,
        long: 64,
    };
    const LLP64: Widths = Widths {
        pointer: 64,
        long: 32,
    };

    #[test]
    fn integers_are_compared_by_width() {
        assert_eq!(engine_builtin("c_int", LP64), "i32");
        assert_eq!(engine_builtin("c_long", LP64), "i64");
        assert_eq!(engine_builtin("c_long", LLP64), "i32");
        assert_eq!(engine_builtin("usize", LP64), "u64");
        assert_eq!(engine_builtin("c_char", LP64), "char");
        assert_eq!(engine_builtin("bindgen_cchar16_t", LP64), "char16");
        assert_eq!(engine_builtin("u8", LP64), "u8");
    }

    #[test]
    fn a_reference_to_const_reads_as_one() {
        let v = json!({ "lref": { "named": "ns::A", "const": true } });
        let t = from_engine(&v, LP64).expect("a type");
        assert_eq!(t.to_string(), "&(const ns::A)");
    }

    #[test]
    fn named_arguments_and_arrays_read() {
        let v = json!({ "array": { "named": "std::vector", "args": [{ "builtin": "c_int" }] }, "len": "4usize" });
        let t = from_engine(&v, LP64).expect("a type");
        assert_eq!(t.to_string(), "[std::vector<i32>; 4]");
    }

    #[test]
    fn a_function_the_engine_holds_by_option_is_a_pointer() {
        let v = json!({ "fn": { "params": [{ "builtin": "c_int" }], "ret": { "builtin": "void" }, "variadic": false } });
        let t = engine_function_pointers(from_engine(&v, LP64).expect("a type"));
        assert_eq!(t.to_string(), "*(fn(i32) -> void)");
    }

    #[test]
    fn named_types_are_mapped_with_their_qualifiers() {
        let v = json!({ "ptr": { "named": "my_int", "const": true } });
        let t = from_engine(&v, LP64)
            .expect("a type")
            .map_named(&mut |_, _| Ty::builtin("i32"));
        assert_eq!(t.to_string(), "*(const i32)");
    }

    #[test]
    fn cpp_spellings_read() {
        let read = |s: &str| from_cpp_spelling(s, LP64).to_string();
        assert_eq!(read("fx_T<int>"), "fx_T<i32>");
        assert_eq!(read("ic_TB<unsigned int>"), "ic_TB<u32>");
        assert_eq!(read("lt_P<int *>"), "lt_P<*(i32)>");
        assert_eq!(
            read("ns::A<const char &, 3>::B<long>"),
            "ns::A<&(const char), ?3>::B<i64>"
        );
        assert_eq!(read("x<y"), "?x<y");
    }

    #[test]
    fn a_shapeless_record_is_refused() {
        assert!(from_engine(&json!({ "nothing": 1 }), LP64).is_err());
        assert_eq!(
            from_engine(&json!({ "text": "x" }), LP64).map(|t| t.shape),
            Ok(Shape::Opaque("x".into()))
        );
    }
}
