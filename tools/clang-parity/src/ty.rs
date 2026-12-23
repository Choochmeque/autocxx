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
    pub fn unqualified(mut self) -> Self {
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
    use super::{engine_builtin, engine_function_pointers, from_engine, Shape, Ty, Widths};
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
    fn a_shapeless_record_is_refused() {
        assert!(from_engine(&json!({ "nothing": 1 }), LP64).is_err());
        assert_eq!(
            from_engine(&json!({ "text": "x" }), LP64).map(|t| t.shape),
            Ok(Shape::Opaque("x".into()))
        );
    }
}
