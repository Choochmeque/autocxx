// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The calling convention a C++ function is declared with.
//!
//! cxx calls each function it declares through a pointer of the default
//! convention, so autocxx calls a function of any other from a C++ wrapper,
//! by name, and the compiler applies the convention.

use super::ConvertErrorFromCpp;

/// How C++ declares one convention, for each compiler which may build the
/// generated C++: its own spelling, or nothing where that compiler has none,
/// in which case it compiled the user's declaration with the default
/// convention too.
struct Spelling {
    /// bindgen's name for it: see [`CallingConvention::Other`].
    name: &'static str,
    /// What the generated C++ calls it, after `AUTOCXX_CALLING_CONVENTION_`.
    macro_suffix: &'static str,
    clang: &'static str,
    /// cl.exe's.
    msvc: &'static str,
    gcc: Option<Gcc>,
}

/// GCC's spelling, and where GCC accepts it: elsewhere it warns that it
/// ignores the attribute.
struct Gcc {
    spelling: &'static str,
    only_where: GccWhere,
}

enum GccWhere {
    /// A preprocessor condition naming the architectures.
    Condition(&'static str),
    /// Wherever `__has_attribute` reports the attribute so named.
    HasAttribute(&'static str),
}

const SPELLINGS: &[Spelling] = &[
    Spelling {
        name: "stdcall",
        macro_suffix: "STDCALL",
        clang: "__attribute__((stdcall))",
        msvc: "__stdcall",
        gcc: Some(Gcc {
            spelling: "__attribute__((stdcall))",
            only_where: GccWhere::Condition("defined(__i386__)"),
        }),
    },
    Spelling {
        name: "fastcall",
        macro_suffix: "FASTCALL",
        clang: "__attribute__((fastcall))",
        msvc: "__fastcall",
        gcc: Some(Gcc {
            spelling: "__attribute__((fastcall))",
            only_where: GccWhere::Condition("defined(__i386__)"),
        }),
    },
    Spelling {
        name: "thiscall",
        macro_suffix: "THISCALL",
        clang: "__attribute__((thiscall))",
        msvc: "__thiscall",
        gcc: Some(Gcc {
            spelling: "__attribute__((thiscall))",
            only_where: GccWhere::Condition("defined(__i386__)"),
        }),
    },
    Spelling {
        name: "vectorcall",
        macro_suffix: "VECTORCALL",
        clang: "__attribute__((vectorcall))",
        msvc: "__vectorcall",
        gcc: None,
    },
    // cl.exe targets Windows, where this is the default.
    Spelling {
        name: "win64",
        macro_suffix: "MS_ABI",
        clang: "__attribute__((ms_abi))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((ms_abi))",
            only_where: GccWhere::Condition("defined(__x86_64__)"),
        }),
    },
    Spelling {
        name: "sysv64",
        macro_suffix: "SYSV_ABI",
        clang: "__attribute__((sysv_abi))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((sysv_abi))",
            only_where: GccWhere::Condition("defined(__x86_64__)"),
        }),
    },
    Spelling {
        name: "aapcs",
        macro_suffix: "AAPCS",
        clang: "__attribute__((pcs(\"aapcs\")))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((pcs(\"aapcs\")))",
            only_where: GccWhere::Condition("defined(__arm__)"),
        }),
    },
    Spelling {
        name: "aapcs-vfp",
        macro_suffix: "AAPCS_VFP",
        clang: "__attribute__((pcs(\"aapcs-vfp\")))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((pcs(\"aapcs-vfp\")))",
            only_where: GccWhere::Condition("defined(__arm__)"),
        }),
    },
    Spelling {
        name: "aarch64_vector_pcs",
        macro_suffix: "AARCH64_VECTOR_PCS",
        clang: "__attribute__((aarch64_vector_pcs))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((aarch64_vector_pcs))",
            only_where: GccWhere::Condition("defined(__aarch64__)"),
        }),
    },
    Spelling {
        name: "regcall",
        macro_suffix: "REGCALL",
        clang: "__attribute__((regcall))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "pascal",
        macro_suffix: "PASCAL",
        clang: "__attribute__((pascal))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "intel_ocl_bicc",
        macro_suffix: "INTEL_OCL_BICC",
        clang: "__attribute__((intel_ocl_bicc))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "swiftcall",
        macro_suffix: "SWIFTCALL",
        clang: "__attribute__((swiftcall))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "swiftasynccall",
        macro_suffix: "SWIFTASYNCCALL",
        clang: "__attribute__((swiftasynccall))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "preserve_most",
        macro_suffix: "PRESERVE_MOST",
        clang: "__attribute__((preserve_most))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "preserve_all",
        macro_suffix: "PRESERVE_ALL",
        clang: "__attribute__((preserve_all))",
        msvc: "",
        gcc: None,
    },
    Spelling {
        name: "preserve_none",
        macro_suffix: "PRESERVE_NONE",
        clang: "__attribute__((preserve_none))",
        msvc: "",
        gcc: Some(Gcc {
            spelling: "__attribute__((preserve_none))",
            only_where: GccWhere::HasAttribute("preserve_none"),
        }),
    },
    Spelling {
        name: "m68k_rtd",
        macro_suffix: "M68K_RTD",
        clang: "__attribute__((m68k_rtd))",
        msvc: "",
        gcc: None,
    },
];

/// The calling convention a function is declared with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CallingConvention {
    /// The default one for its kind of function, which cxx's own calls use.
    #[default]
    Default,
    /// Any other, by the name bindgen gives the `extern` block declaring the
    /// function: Rust's for a convention Rust has, `"win64"` for `ms_abi`
    /// say, and otherwise the clang attribute's, such as `"preserve_most"`.
    Other(String),
}

impl CallingConvention {
    /// The convention of the functions of a block bindgen wrote.
    pub fn from_abi(abi: &syn::Abi) -> Self {
        Self::from_name(abi.name.as_ref().map(syn::LitStr::value).as_deref())
    }

    /// The convention bindgen names so, as an `extern` block's ABI.
    pub fn from_name(name: Option<&str>) -> Self {
        match name {
            None | Some("C" | "C-unwind") => Self::Default,
            Some(name) => Self::Other(name.to_string()),
        }
    }

    /// Whether it is the default convention.
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }

    /// The attribute clang writes after a function type of this convention:
    /// `None` for the default. One with no spelling of its own is written by
    /// bindgen's name for it.
    pub fn clang_attribute(&self) -> Option<String> {
        match self {
            Self::Default => None,
            Self::Other(name) => Some(self.spelling().map_or_else(
                || format!("__attribute__(({name}))"),
                |spelling| spelling.clang.to_string(),
            )),
        }
    }

    /// The convention whose attribute clang writes as `attribute`.
    pub fn from_clang_attribute(attribute: &str) -> Option<Self> {
        SPELLINGS
            .iter()
            .find(|spelling| spelling.clang == attribute)
            .map(|spelling| Self::Other(spelling.name.to_string()))
    }

    fn spelling(&self) -> Option<&'static Spelling> {
        match self {
            Self::Default => None,
            Self::Other(name) => SPELLINGS.iter().find(|spelling| spelling.name == name),
        }
    }

    /// Why autocxx binds no function declared with it: one which exists to
    /// pass scalable vectors, SVE's or the RISC-V vector extension's, which
    /// Rust has no type for, or one autocxx cannot write in C++, which is one
    /// libclang reports only as unexposed.
    pub fn refusal(&self) -> Option<ConvertErrorFromCpp> {
        match self {
            Self::Other(name)
                if name == "aarch64_sve_pcs"
                    || name == "riscv_vector_cc"
                    || name.starts_with("riscv_vls_cc(") =>
            {
                Some(ConvertErrorFromCpp::ScalableVectorCallingConvention(
                    name.clone(),
                ))
            }
            Self::Other(name) if self.spelling().is_none() => Some(
                ConvertErrorFromCpp::UnspellableCallingConvention(name.clone()),
            ),
            Self::Default | Self::Other(_) => None,
        }
    }

    /// Its name where no pointer to a member function can be declared with
    /// it: clang applies `preserve_none` to functions and function pointers
    /// only.
    pub fn without_member_pointers(&self) -> Option<&str> {
        match self {
            Self::Other(name) if name == "preserve_none" => Some(name),
            Self::Default | Self::Other(_) => None,
        }
    }

    /// What goes in front of the `*` of a pointer declarator, or the name of
    /// a function, for the declaration to have this convention: the macro
    /// [`Self::cpp_prelude`] defines, and a space. Empty for the default
    /// convention, and for any [`Self::refusal`] gives a reason for.
    pub fn cpp_declarator_prefix(&self) -> String {
        self.spelling().map_or_else(String::new, |spelling| {
            format!("AUTOCXX_CALLING_CONVENTION_{} ", spelling.macro_suffix)
        })
    }

    /// The definition of the macro [`Self::cpp_declarator_prefix`] names,
    /// once per translation unit.
    pub fn cpp_prelude(&self) -> Option<String> {
        let spelling = self.spelling()?;
        let name = format!("AUTOCXX_CALLING_CONVENTION_{}", spelling.macro_suffix);
        let gcc = match &spelling.gcc {
            None => String::new(),
            Some(Gcc {
                spelling,
                only_where: GccWhere::Condition(condition),
            }) => format!("#elif defined(__GNUC__) && {condition}\n#define {name} {spelling}\n"),
            // Tested only once known to be a macro.
            Some(Gcc {
                spelling,
                only_where: GccWhere::HasAttribute(attribute),
            }) => format!(
                "#elif defined(__GNUC__) && defined(__has_attribute)\n\
                 #if __has_attribute({attribute})\n\
                 #define {name} {spelling}\n\
                 #else\n\
                 #define {name}\n\
                 #endif\n"
            ),
        };
        Some(format!(
            "#ifndef {name}\n\
             #if defined(__clang__)\n\
             #define {name} {}\n\
             #elif defined(_MSC_VER)\n\
             #define {name} {}\n\
             {gcc}\
             #else\n\
             #define {name}\n\
             #endif\n\
             #endif // {name}",
            spelling.clang, spelling.msvc
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::CallingConvention;
    use syn::parse_quote;

    fn of(block: &syn::ItemForeignMod) -> CallingConvention {
        CallingConvention::from_abi(&block.abi)
    }

    #[test]
    fn test_default_calling_convention() {
        for block in [
            parse_quote! { extern "C" {} },
            parse_quote! { extern "C-unwind" {} },
            parse_quote! { extern {} },
        ] {
            assert_eq!(of(&block), CallingConvention::Default);
        }
        for (block, name) in [
            (parse_quote! { extern "stdcall" {} }, "stdcall"),
            (parse_quote! { extern "fastcall" {} }, "fastcall"),
            (parse_quote! { extern "thiscall" {} }, "thiscall"),
            (parse_quote! { extern "vectorcall" {} }, "vectorcall"),
            (parse_quote! { extern "win64" {} }, "win64"),
            (parse_quote! { extern "sysv64" {} }, "sysv64"),
            (parse_quote! { extern "preserve_most" {} }, "preserve_most"),
        ] {
            assert_eq!(of(&block), CallingConvention::Other(name.to_string()));
        }
    }

    #[test]
    fn test_scalable_vector_conventions_are_refused() {
        for name in ["aarch64_sve_pcs", "riscv_vector_cc", "riscv_vls_cc(128)"] {
            assert!(CallingConvention::Other(name.to_string())
                .refusal()
                .is_some());
        }
        assert!(CallingConvention::Default.refusal().is_none());
    }

    /// Each convention bindgen may name is spelled, or refused.
    #[test]
    fn test_every_convention_is_spelled_or_refused() {
        for name in [
            "stdcall",
            "fastcall",
            "thiscall",
            "vectorcall",
            "win64",
            "sysv64",
            "aapcs",
            "aapcs-vfp",
            "aarch64_vector_pcs",
            "regcall",
            "pascal",
            "intel_ocl_bicc",
            "swiftcall",
            "swiftasynccall",
            "preserve_most",
            "preserve_all",
            "preserve_none",
            "m68k_rtd",
        ] {
            let convention = CallingConvention::Other(name.to_string());
            assert!(convention.refusal().is_none(), "{name}");
            let prefix = convention.cpp_declarator_prefix();
            let prelude = convention.cpp_prelude().expect("a spelled convention");
            assert!(prefix.starts_with("AUTOCXX_CALLING_CONVENTION_"), "{name}");
            assert!(
                prelude.contains(&format!("#define {}", prefix.trim_end())),
                "{prelude}"
            );
        }
        let refused = CallingConvention::Other("unexposed calling convention 200".to_string());
        assert!(refused.refusal().is_some());
        assert!(refused.cpp_declarator_prefix().is_empty());
        assert!(refused.cpp_prelude().is_none());
        assert!(CallingConvention::Default
            .cpp_declarator_prefix()
            .is_empty());
        assert!(CallingConvention::Default.cpp_prelude().is_none());
    }

    /// GCC spells an attribute only on the architecture it has it for.
    #[test]
    fn test_prelude_spells_gcc_by_architecture() {
        let prelude = CallingConvention::Other("win64".to_string())
            .cpp_prelude()
            .expect("win64 is spelled");
        assert!(
            prelude.contains(
                "#elif defined(__GNUC__) && defined(__x86_64__)\n\
                 #define AUTOCXX_CALLING_CONVENTION_MS_ABI __attribute__((ms_abi))\n"
            ),
            "{prelude}"
        );
    }

    /// A GCC without the attribute, or without `__has_attribute`, still
    /// preprocesses the prelude.
    #[test]
    fn test_prelude_asks_gcc_for_the_attribute() {
        let prelude = CallingConvention::Other("preserve_none".to_string())
            .cpp_prelude()
            .expect("preserve_none is spelled");
        assert!(
            prelude.contains(
                "#elif defined(__GNUC__) && defined(__has_attribute)\n\
                 #if __has_attribute(preserve_none)\n\
                 #define AUTOCXX_CALLING_CONVENTION_PRESERVE_NONE __attribute__((preserve_none))\n\
                 #else\n\
                 #define AUTOCXX_CALLING_CONVENTION_PRESERVE_NONE\n\
                 #endif\n\
                 #else\n"
            ),
            "{prelude}"
        );
    }

    #[test]
    fn test_member_pointers_of_a_convention() {
        let none = CallingConvention::Other("preserve_none".to_string());
        assert_eq!(none.without_member_pointers(), Some("preserve_none"));
        let most = CallingConvention::Other("preserve_most".to_string());
        assert_eq!(most.without_member_pointers(), None);
        assert_eq!(CallingConvention::Default.without_member_pointers(), None);
    }

    #[test]
    fn test_prelude_spells_each_compiler() {
        let prelude = CallingConvention::Other("vectorcall".to_string())
            .cpp_prelude()
            .expect("vectorcall is spelled");
        assert_eq!(
            prelude,
            "#ifndef AUTOCXX_CALLING_CONVENTION_VECTORCALL\n\
             #if defined(__clang__)\n\
             #define AUTOCXX_CALLING_CONVENTION_VECTORCALL __attribute__((vectorcall))\n\
             #elif defined(_MSC_VER)\n\
             #define AUTOCXX_CALLING_CONVENTION_VECTORCALL __vectorcall\n\
             #else\n\
             #define AUTOCXX_CALLING_CONVENTION_VECTORCALL\n\
             #endif\n\
             #endif // AUTOCXX_CALLING_CONVENTION_VECTORCALL"
        );
    }
}
