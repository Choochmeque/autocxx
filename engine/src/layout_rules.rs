// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Which rules clang laid structs out by, and a check that the compiler
//! building the generated C++ uses the same ones.
//!
//! A by-value type's layout assertions hold each public member to clang's
//! offset, but C++ cannot name a private member's offset or a bitfield's bit,
//! so a flag which moves only those - `-fpack-struct` or `-mms-bitfields`
//! given to the C++ compiler and not to clang, or the other way round - would
//! pass them. Such flags change the rules for every struct, so three structs
//! of autocxx's own show them: a `long long` after a `char`, which packing
//! moves; a `double` after a `char`, which `-malign-double` and its kin move;
//! and two bitfields of different sizes, which Microsoft's rules put in two
//! allocation units and the Itanium ABI's in one. clang measures them as it
//! parses, as [`crate::cpp_standard`] has it report `__cplusplus`, and the
//! generated C++ asserts the same numbers.
//!
//! The structs are named per block, like the generated helpers, and defined
//! after the block's headers on both sides: each block is held to the rules
//! in force where its own headers were read, which `#pragma pack` in one
//! block's headers can make differ from another's in the same translation
//! unit.

use autocxx_parser::IncludeCppConfig;
use syn::{Expr, ExprLit, Item, ItemMod, Lit};

/// The measurements, each below 100, are packed into one constant so that one
/// item carries them through bindgen.
const RADIX: u64 = 100;

/// clang's measurements of the probe structs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutRules {
    /// The offset of the `long long` after a `char`.
    packing: u64,
    /// The offset of the `double` after a `char`.
    double: u64,
    /// The size of a struct of an `unsigned char` and an `unsigned` bitfield.
    bitfields: u64,
}

/// The names of one block's probes.
pub struct ProbeNames {
    constant: String,
    packing: String,
    double: String,
    bitfields: String,
}

impl ProbeNames {
    pub fn new(config: &IncludeCppConfig) -> Self {
        Self {
            constant: config.uniquify_name_per_mod("autocxx_layout_rules_probe"),
            packing: config.uniquify_name_per_mod("autocxx_layout_rules_packing"),
            double: config.uniquify_name_per_mod("autocxx_layout_rules_double"),
            bitfields: config.uniquify_name_per_mod("autocxx_layout_rules_bitfields"),
        }
    }

    /// The constant the parse records the measurements in.
    pub fn constant(&self) -> &str {
        &self.constant
    }

    /// The probe structs, which bindgen is not to report: `generate_all!`
    /// would otherwise bind them as the user's own.
    pub fn structs_to_block(&self) -> [&str; 3] {
        [&self.packing, &self.double, &self.bitfields]
    }

    /// The probe structs, identical on both sides.
    fn structs(&self) -> String {
        let Self {
            packing,
            double,
            bitfields,
            ..
        } = self;
        format!(
            "struct {packing} {{ char c; long long v; }};\n\
             struct {double} {{ char c; double v; }};\n\
             struct {bitfields} {{ unsigned char a : 4; unsigned b : 4; }};\n"
        )
    }

    /// What to append to the header bindgen parses. Marked unused for the
    /// same reason as [`crate::cpp_standard::parse_standard_probe`].
    pub fn probe_text(&self) -> String {
        let Self {
            constant,
            packing,
            double,
            bitfields,
        } = self;
        format!(
            "{}constexpr unsigned long long {constant} __attribute__((unused)) = \
             __builtin_offsetof({packing}, v) * {RADIX}ULL * {RADIX}ULL + \
             __builtin_offsetof({double}, v) * {RADIX}ULL + sizeof({bitfields});\n",
            self.structs()
        )
    }

    /// clang's measurements, taken out of bindgen's output so that nothing
    /// downstream sees the constant. `None` where bindgen reported none.
    pub fn take(&self, bindings: &mut ItemMod) -> Option<LayoutRules> {
        let items = &mut bindings.content.as_mut()?.1;
        let root = items.iter_mut().find_map(|item| match item {
            Item::Mod(m) if m.ident == "root" => Some(m),
            _ => None,
        })?;
        let items = &mut root.content.as_mut()?.1;
        let position = items
            .iter()
            .position(|item| matches!(item, Item::Const(c) if c.ident == self.constant))?;
        let Item::Const(probe) = items.remove(position) else {
            return None;
        };
        let Expr::Lit(ExprLit {
            lit: Lit::Int(value),
            ..
        }) = *probe.expr
        else {
            return None;
        };
        let value: u64 = value.base10_parse().ok()?;
        Some(LayoutRules {
            packing: value / (RADIX * RADIX),
            double: value / RADIX % RADIX,
            bitfields: value % RADIX,
        })
    }

    /// `static_assert`s holding the compiler building the generated C++ to
    /// clang's measurements; where clang reported none, a note which every
    /// compiler prints and none fails on, saying the check is not made.
    pub fn check(&self, rules: Option<LayoutRules>) -> String {
        let Some(LayoutRules {
            packing: packing_at,
            double: double_at,
            bitfields: bitfields_size,
        }) = rules
        else {
            return "#pragma message(\"autocxx could not read which rules clang laid structs \
                    out by, so this compiler is not checked to use the same ones. Give it the \
                    same flags which change how structs are laid out as the clang arguments \
                    autocxx was given.\")\n"
                .to_string();
        };
        let Self {
            packing,
            double,
            bitfields,
            ..
        } = self;
        let remedy = "Rust reads and writes by-value types laid out by clang's rules, so the \
                      C++ compiler and the clang arguments autocxx was given have to agree on \
                      every flag which changes how structs are laid out.";
        format!(
            "{}static_assert(offsetof({packing}, v) == {packing_at}, \"clang put a long long \
             after a char at byte {packing_at}; this compiler puts it elsewhere, as a packing \
             flag such as -fpack-struct given to only one of them does. {remedy}\");\n\
             static_assert(offsetof({double}, v) == {double_at}, \"clang put a double after a \
             char at byte {double_at}; this compiler puts it elsewhere, as an alignment flag \
             such as -malign-double given to only one of them does. {remedy}\");\n\
             static_assert(sizeof({bitfields}) == {bitfields_size}, \"clang laid out bitfields \
             of different types in {bitfields_size} bytes; this compiler lays them out \
             otherwise, as -mms-bitfields given to only one of them does. {remedy}\");\n",
            self.structs()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{LayoutRules, ProbeNames};
    use autocxx_parser::IncludeCppConfig;
    use syn::{parse_quote, ItemMod};

    fn names() -> ProbeNames {
        ProbeNames::new(&IncludeCppConfig::default())
    }

    #[test]
    fn measurements_are_read_back_and_removed() {
        let names = names();
        let probe = syn::Ident::new(names.constant(), proc_macro2::Span::call_site());
        let mut bindings: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    pub const #probe: u64 = 80804u64;
                    pub struct Kept;
                }
            }
        };
        assert_eq!(
            names.take(&mut bindings),
            Some(LayoutRules {
                packing: 8,
                double: 8,
                bitfields: 4,
            })
        );
        assert_eq!(names.take(&mut bindings), None);
    }

    #[test]
    fn check_names_each_measurement() {
        let names = names();
        let check = names.check(Some(LayoutRules {
            packing: 8,
            double: 4,
            bitfields: 8,
        }));
        assert!(check.contains(&format!(
            "static_assert(offsetof({}, v) == 8,",
            names.packing
        )));
        assert!(check.contains(&format!(
            "static_assert(offsetof({}, v) == 4,",
            names.double
        )));
        assert!(check.contains(&format!("static_assert(sizeof({}) == 8,", names.bitfields)));
    }

    #[test]
    fn each_block_has_its_own_probes() {
        let named: IncludeCppConfig = syn::parse_quote! { name!(ffi2) };
        let first = ProbeNames::new(&IncludeCppConfig::default());
        let second = ProbeNames::new(&named);
        assert_ne!(first.constant, second.constant);
        assert_ne!(first.packing, second.packing);
        assert_ne!(first.double, second.double);
        assert_ne!(first.bitfields, second.bitfields);
        assert_eq!(names().packing, first.packing);
    }

    #[test]
    fn missing_measurements_are_reported() {
        assert!(names()
            .check(None)
            .starts_with("#pragma message(\"autocxx could not read"));
    }
}
