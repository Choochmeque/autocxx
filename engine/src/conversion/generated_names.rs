// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Every name autocxx generates, as opposed to the names it takes from C++.
//!
//! Each helper states its pattern and what may collide with it. Callers
//! that retry on a collision (numbering, marking) build each candidate here.

use autocxx_parser::{stable_hash, IncludeCppConfig};
use itertools::Itertools;

/// `<base>_autocxx_<role>`: a companion of `base`, such as a holder's shims
/// and cursor, an allocator, an accessor or a stub filed aside. A user name
/// may equal one; the families which can meet one retry or refuse where they
/// are made. After a base ending in `_` it is `<base>autocxx_underscored_<role>`:
/// cxx refuses `__`, and `<base>autocxx_<role>` would be the companion of the
/// base without the `_`.
pub fn companion(base: &str, role: &str) -> String {
    if base.ends_with('_') {
        format!("{base}{UNDERSCORED}_{role}")
    } else {
        format!("{base}_autocxx_{role}")
    }
}

/// What follows a generated name's base ending in `_` in place of the `_`
/// which would make a `__`.
const UNDERSCORED: &str = "autocxx_underscored";

/// Whether `name` is a [`companion`] in one of `roles`, or a numbered form of
/// one.
pub fn is_companion(name: &str, roles: &[&str]) -> bool {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    roles.iter().any(|role| {
        stem.strip_suffix(role).is_some_and(|rest| {
            rest.ends_with("autocxx_") || rest.ends_with(&format!("{UNDERSCORED}_"))
        })
    })
}

/// A regular expression matching every name [`is_companion`] accepts.
pub fn companion_pattern(roles: &[&str]) -> String {
    format!(".*autocxx_(underscored_)?({})[0-9]*", roles.join("|"))
}

/// `segments` joined by `_` without making a `__` where one segment ends in
/// `_` or the next starts with one. Empty segments are left out. Two lists may join to the same name; the
/// callers number whatever they have already handed out.
pub fn join_without_double_underscores<'a>(segments: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for segment in segments.into_iter().filter(|segment| !segment.is_empty()) {
        let segment = if out.is_empty() {
            segment
        } else {
            if !out.ends_with('_') {
                out.push('_');
            }
            segment.trim_start_matches('_')
        };
        out.push_str(segment);
    }
    out
}

/// `<holder>_autocxx_<role>`: every companion autocxx generates beside a
/// holder (a concrete type it manufactures): the C++ shims and the names the
/// bridge declares them by, a map's cursor, and Rust types such as a map's
/// iterator. C++ symbols take [`per_bridge`] on top; Rust-only companions
/// need none, as each bridge has its own module.
///
/// Cannot meet a name from C++, which [`is_reserved_for_holder_companions`]
/// refuses, nor another holder's companion: no holder name ends in
/// `_autocxx_<role>`, and no role contains `_autocxx_`.
pub fn holder_companion(holder: &str, role: &str) -> String {
    debug_assert!(!role.contains("_autocxx_"));
    companion(holder, role)
}

/// Whether `name`, from C++, lies where [`holder_companion`] names things:
/// `AutocxxConcrete`, which every holder's name contains, and after it
/// `_autocxx_`.
pub fn is_reserved_for_holder_companions(name: &str) -> bool {
    name.find("AutocxxConcrete")
        .is_some_and(|at| name[at..].contains("_autocxx_"))
}

/// `AutocxxClosure<n>_0x<hash>`: the holder of a bridge's `n`th closure
/// signature, whose trampoline and C++ callable are its [`companion`]s.
/// Cannot meet a name from C++, which [`is_reserved_for_closures`] refuses.
pub fn closure_holder(config: &IncludeCppConfig, n: usize) -> String {
    per_bridge(config, &format!("AutocxxClosure{n}"))
}

/// Whether `name`, from C++, lies where [`closure_holder`] names things:
/// `AutocxxClosure`, digits, then `_0x`.
pub fn is_reserved_for_closures(name: &str) -> bool {
    name.strip_prefix("AutocxxClosure").is_some_and(|rest| {
        let after_digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after_digits.len() < rest.len() && after_digits.starts_with("_0x")
    })
}

/// `name` with this `include_cpp!`'s configuration hash appended,
/// `<name>_0x<hash>`, for C++ symbols two bridges in one binary would
/// otherwise share. Two bridges with an identical configuration still
/// collide.
pub fn per_bridge(config: &IncludeCppConfig, name: &str) -> String {
    config.uniquify_name_per_mod(name)
}

/// The traits of the string utilities, which every module of the bindings
/// names.
pub const STRING_UTILITY_TRAITS: &[&str] = &["ToCppString", "AsCppStringView"];

/// The Rust name of the utility making a C++ string from a `&str`.
pub const MAKE_STRING_RUST_NAME: &str = "make_string";

/// The C++ function making a `std::string` from Rust,
/// `autocxx_make_string_0x<hash>`. The parser crate owns the spelling.
pub fn make_string_function(config: &IncludeCppConfig) -> String {
    config.get_makestring_name()
}

/// The C++ class template which reads a function's parameter and return types
/// off its type, `autocxx_signature_0x<hash>`.
pub fn signature_traits(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_signature")
}

/// The `n`th C++ check of a member function's signature,
/// `autocxx_signature_check<n>_0x<hash>`.
pub fn member_signature_check(config: &IncludeCppConfig, n: usize) -> String {
    per_bridge(config, &format!("autocxx_signature_check{n}"))
}

/// The longest name [`concrete_type`] spells out from a definition: MSVC's
/// 2048-character identifier limit, less the 65 characters cxx's
/// `cxxbridge1$unique_ptr$<name>_autocxx_bridged_0x<hash>$release` adds,
/// the most any identifier derived from the name does, less a margin of 63.
pub const CONCRETE_TYPE_NAME_CAP: usize = 1920;

/// A concrete type manufactured for `cpp_definition`, a C++ type cxx cannot
/// spell: the definition flattened to one underscore between words, then
/// `_AutocxxConcrete`, or [`concrete_type_hashed`] where that would be longer
/// than [`CONCRETE_TYPE_NAME_CAP`]. Two definitions may flatten alike; the
/// caller falls back to [`concrete_type_numbered`] or
/// [`concrete_type_hashed`].
pub fn concrete_type(cpp_definition: &str) -> String {
    let readable = readable_concrete_type(cpp_definition);
    if readable.len() > CONCRETE_TYPE_NAME_CAP {
        concrete_type_hashed(cpp_definition)
    } else {
        readable
    }
}

/// Whether [`concrete_type`] names `cpp_definition` by its hash, its
/// flattened definition being too long.
pub fn concrete_type_is_hashed_for_length(cpp_definition: &str) -> bool {
    readable_concrete_type(cpp_definition).len() > CONCRETE_TYPE_NAME_CAP
}

fn readable_concrete_type(cpp_definition: &str) -> String {
    let spelled = spell_indirections(cpp_definition);
    // A name ending this way is one no instantiation without that kind of
    // indirection among its arguments is given, whatever its arguments are
    // called, so theirs stay what they were in any order.
    let suffix = match (spelled.references, spelled.pointers) {
        (false, false) => "AutocxxConcrete",
        (true, false) => "AutocxxConcreteRef",
        (false, true) => "AutocxxConcretePtr",
        (true, true) => "AutocxxConcreteRefPtr",
    };
    let ident = format!(
        "{}_{suffix}",
        spelled
            .text
            .replace(|c: char| !(c.is_ascii_alphanumeric() || c == '_'), "_")
    );
    ident.split('_').filter(|s| !s.is_empty()).join("_")
}

/// A definition with its indirections written out as words.
struct SpelledIndirections {
    text: String,
    references: bool,
    pointers: bool,
}

/// `cpp_definition` with each `&`, `&&` and `*` among template arguments
/// written as `_ref_`, `_rref_` and `_ptr_`, so that two instantiations over
/// references or pointers are not named alike. Those in a function type's
/// parameters are left as they are, which keeps the names of function value
/// types.
fn spell_indirections(cpp_definition: &str) -> SpelledIndirections {
    let mut text = String::with_capacity(cpp_definition.len());
    let mut references = false;
    let mut pointers = false;
    let mut depth = 0usize;
    let mut chars = cpp_definition.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '&' if depth == 0 => {
                references = true;
                if chars.next_if_eq(&'&').is_some() {
                    text.push_str("_rref_");
                } else {
                    text.push_str("_ref_");
                }
                continue;
            }
            '*' if depth == 0 => {
                pointers = true;
                text.push_str("_ptr_");
                continue;
            }
            _ => {}
        }
        text.push(c);
    }
    SpelledIndirections {
        text,
        references,
        pointers,
    }
}

/// `AutocxxConcrete<count>`: a written concrete type whose
/// [`concrete_type`] is taken. Depends on declaration order.
pub fn concrete_type_numbered(count: usize) -> String {
    format!("AutocxxConcrete{count}")
}

/// `AutocxxConcrete_<hash>`: a canonical specialization whose
/// [`concrete_type`] is taken, from its definition alone.
pub fn concrete_type_hashed(cpp_definition: &str) -> String {
    format!("AutocxxConcrete_{:x}", stable_hash(&cpp_definition))
}

/// Whether `name` is one a concrete type for `cpp_definition` is given in
/// place of [`concrete_type`], which another item held: a numbered or hashed
/// retry, or that name numbered.
pub fn concrete_type_is_renamed(name: &str, cpp_definition: &str) -> bool {
    let stem = concrete_type(cpp_definition);
    let is_numbered_form = |of: &str| {
        name.strip_prefix(of)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    name != stem
        && (is_numbered_form("AutocxxConcrete")
            || name == concrete_type_hashed(cpp_definition)
            || is_numbered_form(&concrete_type_hashed(cpp_definition))
            || is_numbered_form(&stem))
}

/// `<stem><n>`: the `n`th retry of a name which was taken.
pub fn numbered(stem: &str, n: usize) -> String {
    format!("{stem}{n}")
}

/// `<stem>_autocxx<n>`, or `<stem>autocxx_underscored<n>` after a stem ending
/// in `_`: the `n`th retry of a bridge name which was taken.
pub fn numbered_bridge_name(stem: &str, n: usize) -> String {
    if stem.ends_with('_') {
        format!("{stem}{UNDERSCORED}{n}")
    } else {
        format!("{stem}_autocxx{n}")
    }
}

/// `<owner>_<member>`: a member filed as an item of its own, such as a
/// method's stub or a subclass's copy of a superclass method. May equal a
/// user's free item of that spelling.
pub fn member_item(owner: &str, member: &str) -> String {
    format!("{owner}_{member}")
}

/// `<stem>_omit<n>`: the form of the function bound as `stem` which leaves out
/// its last `n` arguments for C++ to supply their defaults.
pub fn omitted_arguments(stem: &str, n: usize) -> String {
    join_without_double_underscores([stem, &format!("omit{n}")])
}

/// `set_<member>`: the setter of a data member, called from Rust. May equal a
/// member function or another member's getter, which the accessor pass checks
/// before making one.
pub fn field_setter(member: &str) -> String {
    format!("set_{member}")
}

/// The C++ class holding the copies a `throws!` function's wrapper made of
/// a thrown object, one entry per `exception!` class,
/// `autocxx_exception_copies_0x<hash>`.
pub fn exception_copies(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_exception_copies")
}

/// The C++ function a `throws!` function's wrapper calls from its handlers
/// to copy the thrown object, `autocxx_exception_capture_0x<hash>`.
pub fn exception_capture(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_exception_capture")
}

/// The C++ function destroying an [`exception_copies`] and every copy left in
/// it, `autocxx_exception_destroy_0x<hash>`.
pub fn exception_destroy(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_exception_destroy")
}

/// The hidden parameter of a `throws!` function's C++ wrapper through which
/// the wrapper hands back an [`exception_copies`]. Never forwarded to the
/// function the wrapper calls. The wrapper's other parameters are `arg<n>`
/// and the receiver, so it meets none of them.
pub const EXCEPTION_SLOT: &str = "autocxx_exception_slot";

/// The `n`th candidate for the bridge's name for the parameter
/// [`EXCEPTION_SLOT`] names in C++, and the Rust wrapper's for the local
/// holding it: `autocxx_exception_slot` with `n` `_` appended.
pub fn exception_slot_param(n: usize) -> String {
    trailing_underscores(EXCEPTION_SLOT, n)
}

/// `<stem>` with `n` `_` appended: the `n`th retry of a local of generated
/// Rust which a binding of the same function holds.
pub fn trailing_underscores(stem: &str, n: usize) -> String {
    format!("{stem}{}", "_".repeat(n))
}

/// The Rust static describing a block's [`exception_copies`], which an
/// `autocxx::Exception` compares to tell the blocks' copies apart. Lives in
/// the block's `ffi` module beside the items C++ names. C++ reserves every
/// name containing `__`, so none of those is spelled this way.
pub const EXCEPTION_CLASSES_STATIC: &str = "__AUTOCXX_EXCEPTION_CLASSES";

/// The C++ namespace of the helpers which find a range's `begin` and `end`
/// for `iterable!`, `autocxx_iterable_0x<hash>`.
pub fn iterable_helpers(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_iterable")
}

/// The C++ namespace of the helper converting a standard container's
/// `size_type` to `std::size_t`, `autocxx_size_0x<hash>`.
pub fn size_helpers(config: &IncludeCppConfig) -> String {
    per_bridge(config, "autocxx_size")
}

/// The C++ wrapper around `cxxbridge_name`, `<name>_autocxx_wrapper_0x<hash>`,
/// or `<name>autocxx_underscored_wrapper_0x<hash>` after a name ending in `_`:
/// cxx refuses `__`, and `<name>autocxx_wrapper` would be the wrapper of the
/// name without the `_`.
pub fn function_wrapper(config: &IncludeCppConfig, cxxbridge_name: &str) -> String {
    let name = if cxxbridge_name.ends_with('_') {
        format!("{cxxbridge_name}{UNDERSCORED}_wrapper")
    } else {
        format!("{cxxbridge_name}_autocxx_wrapper")
    };
    per_bridge(config, &name)
}

/// A special member autocxx synthesizes for `ty`,
/// `<ty>_synthetic_<label>_0x<hash>`, or
/// `<ty>autocxx_underscored_synthetic_<label>_0x<hash>` after a `ty` ending in
/// `_`.
pub fn synthetic_special_member(config: &IncludeCppConfig, ty: &str, label: &str) -> String {
    let name = if ty.ends_with('_') {
        format!("{ty}{UNDERSCORED}_synthetic_{label}")
    } else {
        format!("{ty}_synthetic_{label}")
    };
    per_bridge(config, &name)
}

/// `cast_<from>_to_<to><suffix>`: an upcast.
pub fn cast(from: &str, to: &str, suffix: &str) -> String {
    format!("cast_{from}_to_{to}{suffix}")
}

/// `<subclass><suffix>`: the subclass's C++ peer (`Cpp`), its holder
/// (`Holder`) and their ownership helpers. Reserved by the parser against the
/// user's names.
pub fn subclass_item(subclass: &str, suffix: &str) -> String {
    format!("{subclass}{suffix}")
}

/// `<superclass>_<method>_trait_item`.
pub fn subclass_trait_item(superclass: &str, method: &str) -> String {
    format!("{superclass}_{method}_trait_item")
}

/// `<method><marks>_super`: the means of calling the superclass's own
/// `method`, where `marks` is empty or repeated `_autocxx` until free. After a
/// method ending in `_` it is `<method>autocxx_underscored<marks>_super`: cxx
/// refuses `__`, and dropping the `_` would meet the method without it.
pub fn super_fn(method: &str, marks: &str) -> String {
    if method.ends_with('_') {
        format!("{method}{UNDERSCORED}{marks}_super")
    } else {
        format!("{method}{marks}_super")
    }
}

/// The `marks`th candidate for [`super_fn`]: `marks` `_autocxx` marks.
pub fn super_fn_marked(method: &str, marks: usize) -> String {
    super_fn(method, &"_autocxx".repeat(marks))
}

/// The peer's upcast to `superclass`, `As_<superclass>[_mut]`, joined
/// without a `__`. A peer has one superclass, so the joins cannot meet.
pub fn subclass_as(superclass: &str, suffix: &str) -> String {
    join_without_double_underscores(["As", superclass, suffix])
}

/// The peer's `UniquePtr` upcast, `<peer>_As_<superclass>_UniquePtr`, and its
/// Rust method `as_<superclass>_unique_ptr`, joined without a `__`.
pub fn subclass_as_unique_ptr(peer: &str, superclass: &str) -> (String, String) {
    (
        join_without_double_underscores([peer, "As", superclass, "UniquePtr"]),
        join_without_double_underscores(["as", superclass, "unique_ptr"]),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        closure_holder, companion, companion_pattern, concrete_type, concrete_type_hashed,
        concrete_type_is_hashed_for_length, holder_companion, is_companion,
        is_reserved_for_closures, is_reserved_for_holder_companions,
        join_without_double_underscores, numbered_bridge_name, subclass_as, subclass_as_unique_ptr,
        super_fn, CONCRETE_TYPE_NAME_CAP,
    };

    #[test]
    fn companions_match_their_pattern() {
        let roles = ["unshadowed", "nested"];
        let pattern = regex::Regex::new(&format!("^{}$", companion_pattern(&roles)))
            .expect("the pattern is a regular expression");
        for (name, matches) in [
            (companion("A", "unshadowed"), true),
            (companion("A_", "nested"), true),
            (format!("{}12", companion("A", "nested")), true),
            (companion("A", "exposed"), false),
            ("A_unshadowed".to_string(), false),
            ("Aautocxx_nested".to_string(), true),
            ("A_autocxx_nestedB".to_string(), false),
        ] {
            assert_eq!(is_companion(&name, &roles), matches, "{name}");
            assert_eq!(pattern.is_match(&name), matches, "{name}");
        }
    }

    #[test]
    fn subclass_names_after_a_trailing_underscore_have_no_double_underscore() {
        assert_eq!(subclass_as("Base", "_mut"), "As_Base_mut");
        assert_eq!(subclass_as("Base_", ""), "As_Base_");
        assert_eq!(subclass_as("Base_", "_mut"), "As_Base_mut");
        assert_eq!(
            subclass_as_unique_ptr("MySubCpp", "Base_"),
            (
                "MySubCpp_As_Base_UniquePtr".to_string(),
                "as_Base_unique_ptr".to_string()
            )
        );
        assert_eq!(super_fn("value", ""), "value_super");
        assert_eq!(super_fn("value_", ""), "value_autocxx_underscored_super");
        assert_eq!(
            super_fn("value_", "_autocxx"),
            "value_autocxx_underscored_autocxx_super"
        );
    }

    #[test]
    fn names_after_a_trailing_underscore_have_no_double_underscore() {
        assert_eq!(companion("Range", "alloc"), "Range_autocxx_alloc");
        assert_eq!(
            companion("Range_", "alloc"),
            "Range_autocxx_underscored_alloc"
        );
        assert_ne!(companion("Range_", "alloc"), companion("Range", "alloc"));
        assert_eq!(numbered_bridge_name("y", 1), "y_autocxx1");
        assert_eq!(numbered_bridge_name("y_", 1), "y_autocxx_underscored1");
        assert_eq!(join_without_double_underscores(["a", "b"]), "a_b");
        assert_eq!(join_without_double_underscores(["a_", "b"]), "a_b");
        assert_eq!(join_without_double_underscores(["a", "_b"]), "a_b");
        assert_eq!(join_without_double_underscores(["a_", "__b"]), "a_b");
        assert_eq!(join_without_double_underscores(["_a", "b_"]), "_a_b_");
        assert_eq!(
            join_without_double_underscores(["As", "Base", ""]),
            "As_Base"
        );
    }

    #[test]
    fn references_among_template_arguments_are_named() {
        assert_eq!(
            concrete_type("std::pair<rp::A, rp::B>"),
            "std_pair_rp_A_rp_B_AutocxxConcrete"
        );
        assert_eq!(
            concrete_type("std::pair<rp::A&, const rp::B&>"),
            "std_pair_rp_A_ref_const_rp_B_ref_AutocxxConcreteRef"
        );
        assert_eq!(
            concrete_type("std::pair<rp::A&&, rp::B&&>"),
            "std_pair_rp_A_rref_rp_B_rref_AutocxxConcreteRef"
        );
        // A class called `A_ref` keeps the name it always had.
        assert_eq!(
            concrete_type("std::pair<A_ref, A_ref>"),
            "std_pair_A_ref_A_ref_AutocxxConcrete"
        );
        assert_ne!(
            concrete_type("std::pair<A&, A&>"),
            concrete_type("std::pair<A_ref, A_ref>")
        );
        assert_eq!(
            concrete_type("std::function<void(const std::string&)>"),
            "std_function_void_const_std_string_AutocxxConcrete"
        );
    }

    #[test]
    fn pointers_among_template_arguments_are_named() {
        assert_eq!(concrete_type("T1<int>"), "T1_int_AutocxxConcrete");
        assert_eq!(concrete_type("T1<int*>"), "T1_int_ptr_AutocxxConcretePtr");
        assert_eq!(
            concrete_type("T1<int**>"),
            "T1_int_ptr_ptr_AutocxxConcretePtr"
        );
        assert_eq!(
            concrete_type("T1<const int*>"),
            "T1_const_int_ptr_AutocxxConcretePtr"
        );
        assert_eq!(
            concrete_type("T1<int* const>"),
            "T1_int_ptr_const_AutocxxConcretePtr"
        );
        assert_eq!(
            concrete_type("std::pair<A&, B*>"),
            "std_pair_A_ref_B_ptr_AutocxxConcreteRefPtr"
        );
        // A class called `A_ptr` keeps the name it always had.
        assert_eq!(concrete_type("T1<A_ptr>"), "T1_A_ptr_AutocxxConcrete");
        assert_ne!(concrete_type("T1<A*>"), concrete_type("T1<A_ptr>"));
        assert_ne!(
            concrete_type("std::pair<A_ref, B*>"),
            concrete_type("std::pair<A&, B*>")
        );
        assert_eq!(
            concrete_type("std::function<void(const int*)>"),
            "std_function_void_const_int_AutocxxConcrete"
        );
    }

    /// A definition whose flattened name is `len` characters long.
    fn definition_named_at(len: usize) -> String {
        let suffix = "_AutocxxConcrete".len();
        format!("W<{}>", "a".repeat(len - suffix - 2))
    }

    #[test]
    fn concrete_type_names_past_the_cap_by_hash() {
        let at_cap = definition_named_at(CONCRETE_TYPE_NAME_CAP);
        assert_eq!(concrete_type(&at_cap).len(), CONCRETE_TYPE_NAME_CAP);
        assert!(concrete_type(&at_cap).starts_with("W_aaa"));
        assert!(!concrete_type_is_hashed_for_length(&at_cap));
        let past_cap = definition_named_at(CONCRETE_TYPE_NAME_CAP + 1);
        assert!(concrete_type_is_hashed_for_length(&past_cap));
        assert_eq!(concrete_type(&past_cap), concrete_type_hashed(&past_cap));
        assert!(concrete_type(&past_cap).starts_with("AutocxxConcrete_"));
        assert_eq!(concrete_type(&past_cap), concrete_type(&past_cap.clone()));
        let other = past_cap.replacen('a', "b", 1);
        assert_ne!(concrete_type(&past_cap), concrete_type(&other));
    }

    #[test]
    fn holder_companions_are_reserved_and_distinct() {
        let holder = concrete_type("std::map<int, int>");
        let roles = [
            "new",
            "bridged",
            "len",
            "is_empty",
            "get",
            "get_str",
            "get_copied",
            "get_copied_str",
            "index_mut",
            "index_mut_str",
            "try_insert",
            "try_insert_str",
            "insert_or_assign",
            "insert_or_assign_str",
            "try_insert_str_value",
            "insert_or_assign_str_value",
            "try_insert_str_str_value",
            "insert_or_assign_str_str_value",
            "erase",
            "erase_str",
            "iter",
            "next",
            "cursor",
            "iterator",
        ];
        let names: std::collections::HashSet<String> = roles
            .iter()
            .map(|role| holder_companion(&holder, role))
            .collect();
        assert_eq!(names.len(), roles.len());
        for name in &names {
            assert!(is_reserved_for_holder_companions(name), "{name}");
            assert_ne!(name, &holder);
        }
        assert!(!is_reserved_for_holder_companions(&holder));
        assert!(!is_reserved_for_holder_companions("foo_autocxx_hidden"));
        assert!(!is_reserved_for_holder_companions("AutocxxConcrete"));
    }

    #[test]
    fn renamed_concrete_types_are_told_apart() {
        let definition = "Crate<uint32_t>";
        let stem = super::concrete_type(definition);
        assert!(!super::concrete_type_is_renamed(&stem, definition));
        assert!(super::concrete_type_is_renamed(
            &format!("{stem}1"),
            definition
        ));
        assert!(super::concrete_type_is_renamed(
            "AutocxxConcrete0",
            definition
        ));
        assert!(super::concrete_type_is_renamed(
            &super::concrete_type_hashed(definition),
            definition
        ));
        assert!(!super::concrete_type_is_renamed("MyCrate", definition));
    }

    #[test]
    fn closure_holders_are_reserved() {
        let holder = closure_holder(&autocxx_parser::IncludeCppConfig::default(), 3);
        assert!(is_reserved_for_closures(&holder), "{holder}");
        assert!(is_reserved_for_closures(&companion(&holder, "call")));
        assert!(!is_reserved_for_closures("AutocxxClosure"));
        assert!(!is_reserved_for_closures("AutocxxClosureSet"));
        assert!(!is_reserved_for_closures("AutocxxClosure3"));
    }
}
