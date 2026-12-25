// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which C++ standard the headers were parsed at.
//!
//! autocxx parses at the standard in [`crate::AUTOCXX_CLANG_ARGS`] and puts it
//! first in the argument vector so a caller's `-std=` overrides it - the escape
//! for C++ which only parses at an older standard. Two things depend on which
//! one won. A `noexcept(expr)` is resolved in a function's canonical type only
//! from C++17, where the exception specification is part of the type, so
//! reading that type without knowing the standard would take a function
//! declared `noexcept` for one which may throw. And the generated C++ says so
//! when it is compiled at an older standard than the one its bindings were
//! generated from.
//!
//! clang is asked rather than its arguments read: the header bindgen parses
//! ends with a constant holding `__cplusplus`, which bindgen evaluates and
//! emits like any other, and [`take_parse_standard`] reads it back out of the
//! bindings and removes it. That is the value clang itself used, whatever the
//! arguments, the driver mode or `BINDGEN_EXTRA_CLANG_ARGS` said.

use syn::{Expr, ExprLit, Item, ItemMod, Lit};

/// The constant the parse records `__cplusplus` in. A name of autocxx's own,
/// like the helpers its generated C++ declares, which a header declaring the
/// same name would collide with.
pub const PARSE_STANDARD_PROBE: &str = "autocxx_parse_standard_probe";

/// The value of `__cplusplus` from C++17 on.
const CPLUSPLUS_17: u32 = 201703;

/// What to append to the header bindgen parses. Marked unused because nothing
/// uses it, which `-Wunused-const-variable` would otherwise report, and the
/// caller's clang arguments may make that an error.
pub fn parse_standard_probe() -> String {
    format!("constexpr long {PARSE_STANDARD_PROBE} __attribute__((unused)) = __cplusplus;\n")
}

/// The value of `__cplusplus` the headers were parsed with, taken out of
/// bindgen's output so that nothing downstream sees the constant.
///
/// `None` where bindgen reported no such constant.
pub fn take_parse_standard(bindings: &mut ItemMod) -> Option<u32> {
    let items = &mut bindings.content.as_mut()?.1;
    let root = items.iter_mut().find_map(|item| match item {
        Item::Mod(m) if m.ident == "root" => Some(m),
        _ => None,
    })?;
    let items = &mut root.content.as_mut()?.1;
    let position = items
        .iter()
        .position(|item| matches!(item, Item::Const(c) if c.ident == PARSE_STANDARD_PROBE))?;
    let Item::Const(probe) = items.remove(position) else {
        unreachable!("found as a const above");
    };
    match *probe.expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(value),
            ..
        }) => value.base10_parse().ok(),
        _ => None,
    }
}

/// Whether a function's exception specification is part of its type at the
/// standard the headers were parsed at, which is what decides whether a
/// `noexcept(expr)` resolves to an answer autocxx can read.
///
/// An unknown standard reads as "no": the refusal that answer leads to is the
/// one autocxx gave before it read canonical types at all.
pub fn exception_specifications_are_part_of_the_type(parse_cplusplus: Option<u32>) -> bool {
    parse_cplusplus.is_some_and(|value| value >= CPLUSPLUS_17)
}

/// Whether `using B::B;` makes `B`'s default constructor one the derived
/// class can be constructed with, as P0136 made it in C++17
/// ([namespace.udecl]/3); before that, C++ inherited no constructor taking
/// no arguments. clang and gcc apply the change at every standard, and
/// cl.exe only from C++17, so for an MSVC target an earlier or unknown parse
/// standard reads as "no". The generated C++ warns where it is compiled at an
/// older standard than the headers were parsed at.
pub fn default_constructors_are_inherited(parse_cplusplus: Option<u32>, msvc_target: bool) -> bool {
    !msvc_target || parse_cplusplus.is_some_and(|value| value >= CPLUSPLUS_17)
}

#[cfg(test)]
mod tests {
    use super::{
        default_constructors_are_inherited, exception_specifications_are_part_of_the_type,
        take_parse_standard, PARSE_STANDARD_PROBE,
    };
    use quote::format_ident;
    use syn::{parse_quote, Item, ItemMod};

    fn bindings_with(probe: Option<Item>) -> ItemMod {
        let probe = probe.into_iter();
        parse_quote! {
            mod bindgen {
                pub mod root {
                    pub struct Before;
                    #(#probe)*
                    pub const after: u32 = 1;
                }
            }
        }
    }

    fn root_items(bindings: &ItemMod) -> Vec<String> {
        let Some((_, items)) = &bindings.content else {
            panic!("no content")
        };
        let Some(Item::Mod(root)) = items.first() else {
            panic!("no root mod")
        };
        root.content
            .as_ref()
            .unwrap()
            .1
            .iter()
            .map(|item| match item {
                Item::Struct(s) => s.ident.to_string(),
                Item::Const(c) => c.ident.to_string(),
                _ => panic!("unexpected item"),
            })
            .collect()
    }

    #[test]
    fn the_probe_is_read_and_removed() {
        let name = format_ident!("{}", PARSE_STANDARD_PROBE);
        for value in [201402u32, 201703, 202002, 202302] {
            let literal = proc_macro2::Literal::u32_unsuffixed(value);
            let mut bindings = bindings_with(Some(parse_quote! {
                pub const #name: ::std::os::raw::c_long = #literal;
            }));
            assert_eq!(take_parse_standard(&mut bindings), Some(value));
            assert_eq!(root_items(&bindings), ["Before", "after"]);
        }
    }

    #[test]
    fn no_probe_is_no_answer() {
        let mut bindings = bindings_with(None);
        assert_eq!(take_parse_standard(&mut bindings), None);
        assert_eq!(root_items(&bindings), ["Before", "after"]);
    }

    #[test]
    fn a_probe_with_no_integer_is_no_answer() {
        let name = format_ident!("{}", PARSE_STANDARD_PROBE);
        let mut bindings = bindings_with(Some(parse_quote! {
            pub const #name: ::std::os::raw::c_long = unknown;
        }));
        assert_eq!(take_parse_standard(&mut bindings), None);
        assert_eq!(root_items(&bindings), ["Before", "after"]);
    }

    #[test]
    fn specifications_are_in_the_type_from_cpp17() {
        assert!(!exception_specifications_are_part_of_the_type(None));
        assert!(!exception_specifications_are_part_of_the_type(Some(199711)));
        assert!(!exception_specifications_are_part_of_the_type(Some(201103)));
        assert!(!exception_specifications_are_part_of_the_type(Some(201402)));
        assert!(exception_specifications_are_part_of_the_type(Some(201703)));
        assert!(exception_specifications_are_part_of_the_type(Some(202002)));
        assert!(exception_specifications_are_part_of_the_type(Some(202302)));
    }

    #[test]
    fn default_constructors_are_inherited_from_cpp17_on_msvc() {
        assert!(default_constructors_are_inherited(None, false));
        assert!(default_constructors_are_inherited(Some(201402), false));
        assert!(!default_constructors_are_inherited(None, true));
        assert!(!default_constructors_are_inherited(Some(201402), true));
        assert!(default_constructors_are_inherited(Some(201703), true));
        assert!(default_constructors_are_inherited(Some(202002), true));
    }
}
