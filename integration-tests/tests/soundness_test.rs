// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Safe Rust which used to reach undefined behaviour through generated code.

use autocxx_integration_tests::{
    directives_from_lists, make_msvc_warning_scope, run_test, run_test_ex,
    run_test_expect_fail_with_error,
};
use indoc::indoc;
use quote::quote;

/// Moving out of a null `UniquePtr` panics rather than forming a reference
/// to address zero.
#[test]
fn test_move_out_of_null_unique_ptr_panics() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Mv {
            Mv() : v(1) {}
            Mv(Mv&& other) : v(other.v) {}
            int32_t v;
        };
        inline int32_t take_mv(Mv m) { return m.v; }
    "};
    let rs = quote! {
        let null = std::panic::catch_unwind(|| {
            let p: cxx::UniquePtr<ffi::Mv> = cxx::UniquePtr::null();
            ffi::take_mv(as_mov(p))
        })
        .expect_err("moving out of a null UniquePtr did not panic");
        assert_eq!(
            null.downcast_ref::<&str>(),
            Some(&"Moved out of a NULL UniquePtr")
        );
        let direct = std::panic::catch_unwind(|| {
            use autocxx::moveit::AsMove;
            let p: cxx::UniquePtr<ffi::Mv> = cxx::UniquePtr::null();
            autocxx::moveit::slot!(#[dropping] storage);
            drop(p.as_move(storage));
        })
        .expect_err("moving out of a null UniquePtr did not panic");
        assert_eq!(
            direct.downcast_ref::<&str>(),
            Some(&"Moved out of a NULL UniquePtr")
        );
        let full = ffi::Mv::new().within_unique_ptr();
        assert_eq!(ffi::take_mv(as_mov(full)), 1);
    };
    run_test("", hdr, rs, &["Mv", "take_mv"], &[]);
}

/// Constructing in place never picks a user's placement `operator new` whose
/// argument the object pointer converts to.
#[test]
fn test_construction_ignores_user_placement_new() {
    let hdr = indoc! {"
        #include <cstddef>
        #include <cstdint>
        struct Pool {
            Pool() : v(7) {}
            Pool(const Pool& other) : v(other.v + 1) {}
            Pool(Pool&& other) : v(other.v) {}
            int32_t v;
        };
        inline int32_t& pool_news_counter() {
            static int32_t count = 0;
            return count;
        }
        inline void* operator new(std::size_t, Pool* pool) {
            ++pool_news_counter();
            return pool;
        }
        inline void operator delete(void*, Pool*) {}
        inline int32_t pool_news() { return pool_news_counter(); }
        inline int32_t pool_value(const Pool& pool) { return pool.v; }
        inline Pool make_pool() { return Pool(); }
    "};
    let rs = quote! {
        moveit! { let made = ffi::Pool::new(); }
        assert_eq!(ffi::pool_value(&made), 7);
        assert_eq!(ffi::pool_news(), 0);
        moveit! { let copied = autocxx::moveit::new::copy(&*made); }
        assert_eq!(ffi::pool_value(&copied), 8);
        assert_eq!(ffi::pool_news(), 0);
        moveit! { let moved = autocxx::moveit::new::mov(copied); }
        assert_eq!(ffi::pool_value(&moved), 8);
        assert_eq!(ffi::pool_news(), 0);
        let returned = ffi::make_pool().within_unique_ptr();
        assert_eq!(ffi::pool_value(&returned), 7);
        assert_eq!(ffi::pool_news(), 0);
    };
    run_test(
        "",
        hdr,
        rs,
        &["Pool", "pool_news", "pool_value", "make_pool"],
        &[],
    );
}

const SIGNED_ENUM_BITFIELD_HDR: &str = indoc! {"
    #include <cstdint>
    enum Mode { Off = -1, On = 1 };
    struct Cfg {
        Mode m : 2;
        int32_t pad;
    };
    inline Cfg make_cfg(Mode m) {
        Cfg cfg;
        cfg.m = m;
        cfg.pad = 0;
        return cfg;
    }
    inline int32_t mode_of(Cfg cfg) { return static_cast<int32_t>(cfg.m); }
"};

/// A bitfield of an enum whose values go negative reads back sign-extended,
/// as C++ reads it.
#[test]
fn test_signed_enum_bitfield_reads_negative_values() {
    let rs = quote! {
        let off = ffi::make_cfg(ffi::Mode::Off);
        assert!(off.m() == ffi::Mode::Off);
        let on = ffi::make_cfg(ffi::Mode::On);
        assert!(on.m() == ffi::Mode::On);
        let mut set = ffi::make_cfg(ffi::Mode::On);
        set.set_m(ffi::Mode::Off);
        assert_eq!(ffi::mode_of(set), -1);
    };
    run_test(
        "",
        SIGNED_ENUM_BITFIELD_HDR,
        rs,
        &["make_cfg", "mode_of"],
        &["Cfg"],
    );
}

/// The same for a Rust enum, where reading the bits zero-extended would
/// produce a value which is none of its variants.
#[test]
fn test_signed_rust_enum_bitfield_reads_negative_values() {
    let rs = quote! {
        assert!(matches!(ffi::make_cfg(ffi::Mode::Off).m(), ffi::Mode::Off));
        assert!(matches!(ffi::make_cfg(ffi::Mode::On).m(), ffi::Mode::On));
    };
    run_test_ex(
        "",
        SIGNED_ENUM_BITFIELD_HDR,
        rs,
        quote! {
            generate!("make_cfg")
            generate!("mode_of")
            generate_pod!("Cfg")
            enum_style!(RustifiedEnum, "Mode")
        },
        None,
        None,
        None,
    );
}

const WCHAR_BITFIELD_HDR: &str = indoc! {"
    #include <cstdint>
    enum class Glyph : wchar_t { Low = 1, High = 3 };
    struct Text {
        wchar_t c : 4;
        Glyph g : 2;
        int32_t pad;
    };
    inline Text make_text(int32_t c, uint32_t g) {
        Text t;
        t.c = static_cast<wchar_t>(c);
        t.g = static_cast<Glyph>(g);
        t.pad = 0;
        return t;
    }
    inline uint32_t c_of(const Text& t) { return static_cast<uint32_t>(t.c); }
    inline uint32_t g_of(const Text& t) { return static_cast<uint32_t>(t.g); }
"};

/// Reads the two bitfields of `Text` holding -1 and `Glyph::High`, and
/// checks them against what C++ reads and against `expected`.
fn wchar_bitfield_check(expected: u32) -> proc_macro2::TokenStream {
    quote! {
        let text = ffi::make_text(-1, 3);
        assert_eq!(text.c().0 as u32, ffi::c_of(&text));
        assert_eq!(text.g().0 .0 as u32, ffi::g_of(&text));
        assert_eq!(ffi::c_of(&text), #expected);
        assert_eq!(ffi::g_of(&text), if #expected == 15 { 3 } else { #expected });
    }
}

/// `wchar_t` is signed or unsigned as the target says, and a `wchar_t`
/// bitfield, or one of an enum based on `wchar_t`, reads as C++ reads it:
/// sign-extended where `wchar_t` is signed - x86-64 Linux, macOS - so -1
/// reads back as -1, and zero-extended where it is not - Windows, where it is
/// an unsigned 16-bit integer, and Arm outside Apple, NetBSD and OpenBSD - so
/// the same four bits read back as 15. The targets are those of
/// `autocxx::wchar_t`.
#[test]
fn test_wchar_bitfields_read_with_the_target_signedness() {
    let unsigned = cfg!(any(
        windows,
        target_os = "cygwin",
        target_os = "uefi",
        target_os = "aix",
        all(
            any(target_arch = "arm", target_arch = "aarch64"),
            not(target_vendor = "apple"),
            not(any(target_os = "netbsd", target_os = "openbsd"))
        )
    ));
    let expected: u32 = if unsigned { 15 } else { u32::MAX };
    run_test(
        "",
        WCHAR_BITFIELD_HDR,
        wchar_bitfield_check(expected),
        &["make_text", "c_of", "g_of"],
        &["Text"],
    );
}

/// A narrow bitfield of a 128-bit type extends like any other. MSVC has no
/// 128-bit integer.
#[cfg(not(windows))]
#[test]
fn test_signed_bitfield_of_128_bit_type_reads_negative_values() {
    use crate::builder_modifiers::make_cpp17_adder;
    use autocxx_integration_tests::directives_from_lists;
    let hdr = indoc! {"
        struct Wide {
            __int128 x : 3;
            __int128 y;
        };
        inline Wide make_wide(int v) {
            Wide wide;
            wide.x = v;
            wide.y = 0;
            return wide;
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::make_wide(autocxx::c_int(-1)).x(), -1);
        assert_eq!(ffi::make_wide(autocxx::c_int(3)).x(), 3);
    };
    // C++17, for the aligned `operator new` a 16-byte-aligned class needs.
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["make_wide"], &["Wide"], None),
        make_cpp17_adder(),
        None,
        None,
    );
}

/// A base less aligned than the base before it may sit in that base's tail
/// padding, which a Rust field of the earlier base's type leaves no room
/// for, so the class is not POD.
#[test]
fn test_pod_refuses_base_which_may_reuse_tail_padding() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Wide {
            Wide() : i(1), a(2), b(3), c(4) {}
            int32_t i;
            char a, b, c;
        };
        struct Narrow {
            Narrow() : x(true), y(false) {}
            bool x, y;
        };
        struct Both : Wide, Narrow {
            Both() : z(5) {}
            int32_t z;
        };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Both"],
        "Type Both could not be POD because its base class Narrow is less aligned than the base \
         class Wide before it",
    );
}

/// Bases in order of rising alignment are where Rust puts them unless the
/// class is packed or something aligned hides that it is, which nothing
/// autocxx sees can rule out, so a class with more than one base with data
/// is not POD.
#[test]
fn test_pod_refuses_bases_in_rising_alignment() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Narrow {
            Narrow() : x(true), y(false) {}
            bool x, y;
        };
        struct Wide {
            Wide() : i(1), a(2), b(3), c(4) {}
            int32_t i;
            char a, b, c;
        };
        struct Both : Narrow, Wide {
            Both() : z(5) {}
            int32_t z;
        };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Both"],
        "Type Both could not be POD because it has more than one base class and at least one of them has data",
    );
}

const PACKED_BASES_HDR: &str = indoc! {"
    #include <cstdint>
    struct Wide {
        Wide() : i(1), a(2), b(3), c(4) {}
        int32_t i;
        char a, b, c;
    };
    struct Other {
        Other() : x(6) {}
        int32_t x;
    };
    struct Byte { char b; };
    struct Word { int32_t w; };
    struct alignas(4) Anchor { int32_t a; };
    #pragma pack(push, 1)
    struct Packed : Wide, Other {};
    struct alignas(4) Realigned : Wide, Other {};
    struct Anchored : Byte, Word, Anchor {};
    #pragma pack(pop)
    struct alignas(8) Aligned : Wide, Other { int32_t tail; };
"};

/// `#pragma pack` places a later base where a Rust field of its type cannot
/// be, and an alignment specifier - on the class, on a base or, under MSVC,
/// anywhere inside one - can raise the class's size and alignment back and
/// hide it. `Packed` is smaller than its bases' fields where the ABI reuses
/// `Wide`'s tail padding, and refused for that; every other class here has
/// more than one base with data.
#[test]
fn test_pod_refuses_packed_and_aligned_classes_with_several_bases() {
    let packed_reason = if cfg!(target_env = "msvc") {
        "Type Packed could not be POD because it has more than one base class and at least one of them has data"
    } else {
        "Type Packed could not be POD because the C++ compiler leaves its base classes less room"
    };
    run_test_expect_fail_with_error(
        "",
        PACKED_BASES_HDR,
        quote! {},
        &[],
        &["Packed"],
        packed_reason,
    );
    for ty in ["Realigned", "Aligned"] {
        run_test_expect_fail_with_error(
            "",
            PACKED_BASES_HDR,
            quote! {},
            &[],
            &[ty],
            &format!(
                "Type {ty} could not be POD because it has more than one base class and at least one of them has data"
            ),
        );
    }
    // Refused for its packing, which shows, or for its several bases, by ABI.
    run_test_expect_fail_with_error(
        "",
        PACKED_BASES_HDR,
        quote! {},
        &[],
        &["Anchored"],
        "Type Anchored could not be POD because",
    );
}

/// An empty base gets no field, and its own alignment is not limited by the
/// packing, so an aligned one raises a packed class's alignment back up.
/// MSVC warns (C4324) for an empty class padded to its alignment specifier.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_pod_refuses_packed_class_hidden_by_aligned_empty_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Wide {
            Wide() : i(1), a(2), b(3), c(4) {}
            int32_t i;
            char a, b, c;
        };
        struct Other {
            Other() : x(6) {}
            int32_t x;
        };
        struct alignas(4) Empty {};
        #pragma pack(push, 1)
        struct Hidden : Empty, Wide, Other {};
        #pragma pack(pop)
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Hidden"],
        "Type Hidden could not be POD because it has more than one base class and at least one of them has data",
    );
}

/// An empty base takes no room beside a base with data unless the two hold
/// empty subobjects of one type, which C++ keeps at different addresses, and
/// then the base with data moves while Rust puts its field at offset zero.
#[test]
fn test_pod_refuses_base_with_data_beside_an_empty_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct E {};
        struct Left : E {};
        struct Data : E {
            Data() : x(9) {}
            int32_t x;
        };
        struct D : Left, Data {};
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["D"],
        "Type D could not be POD because it has more than one base class and at least one of \
         them has data",
    );
}

/// A template instantiation counts as a base like any other.
#[test]
fn test_pod_refuses_base_with_data_beside_an_empty_instantiation() {
    let hdr = indoc! {"
        #include <cstdint>
        template <typename T> struct Tag {};
        struct Data {
            int32_t x;
        };
        struct D : Tag<int>, Data {};
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["D"],
        "Type D could not be POD because it has more than one base class and at least one of \
         them has data",
    );
}

/// Empty bases alone take no room, so the class's own fields stay where
/// Rust puts them.
#[test]
fn test_pod_keeps_class_with_several_empty_bases() {
    let hdr = indoc! {"
        #include <cstdint>
        struct First {};
        struct Second {};
        struct D : First, Second {
            int32_t x;
        };
        inline D make_d(int32_t x) {
            D d;
            d.x = x;
            return d;
        }
    "};
    let rs = quote! {
        assert_eq!(ffi::make_d(7).x, 7);
    };
    run_test("", hdr, rs, &["make_d"], &["D"]);
}

/// A single base sits at the start of the class, where its Rust field is,
/// whatever the class's alignment.
#[test]
fn test_pod_keeps_aligned_class_with_one_base() {
    let rs = quote! {
        let single = ffi::make_single();
        assert_eq!(single._base.i, 1);
        assert_eq!(single._base.c, 4);
    };
    let hdr = indoc! {"
        #include <cstdint>
        struct Wide {
            Wide() : i(1), a(2), b(3), c(4) {}
            int32_t i;
            char a, b, c;
        };
        struct alignas(8) Single : Wide {};
        inline Single make_single() { return Single(); }
    "};
    run_test("", hdr, rs, &["make_single"], &["Single"]);
}

/// The same, where the earlier base is named through an alias.
#[test]
fn test_pod_refuses_aliased_base_which_may_lend_tail_padding() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Wide {
            Wide() : i(1), a(2), b(3), c(4) {}
            int32_t i;
            char a, b, c;
        };
        struct Narrow {
            Narrow() : x(true), y(false) {}
            bool x, y;
        };
        using WideAlias = Wide;
        struct Both : WideAlias, Narrow {
            Both() : z(5) {}
            int32_t z;
        };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Both"],
        "Type Both could not be POD because its base class Narrow is less aligned than the base \
         class Wide before it",
    );
}

/// A member which bindgen names like a base field is not a base.
#[test]
fn test_pod_keeps_member_named_like_a_base_field() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Word {
            Word() : i(1) {}
            int32_t i;
        };
        struct Byte {
            Byte() : c(2) {}
            char c;
        };
        struct Holder : Word {
            Holder() : z(3) {}
            Byte _base_1;
            char z;
        };
        inline Holder make_holder() { return Holder(); }
    "};
    let rs = quote! {
        let holder = ffi::make_holder();
        assert_eq!(holder._base.i, 1);
        assert_eq!(holder._base_1.c, 2);
        assert_eq!(holder.z, 3);
    };
    run_test("", hdr, rs, &["make_holder"], &["Holder"]);
}

const MISALIGNED_MESSAGE: &str = "could not be POD because packing puts one of its data members \
                                  at an offset the member's alignment does not divide";

/// An alignment attribute on a packed class restores the size and alignment
/// packing took away, which hides the packing from both.
#[test]
fn test_pod_refuses_packed_class_with_its_own_alignment() {
    let hdr = indoc! {"
        #include <cstdint>
        #pragma pack(push, 1)
        struct alignas(4) Moved {
            int8_t b;
            int32_t x;
        };
        #pragma pack(pop)
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Moved"],
        &format!("Type Moved {MISALIGNED_MESSAGE}"),
    );
}

/// The same with the moved member after a base.
#[test]
fn test_pod_refuses_packed_class_with_its_own_alignment_and_a_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Byte {
            int8_t b;
        };
        #pragma pack(push, 1)
        struct alignas(4) Moved : Byte {
            int32_t x;
        };
        #pragma pack(pop)
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Moved"],
        &format!("Type Moved {MISALIGNED_MESSAGE}"),
    );
}

/// `packed` and `aligned` together are written `repr(packed(4))`, which
/// lets a member keep an alignment of four the packing took away.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_pod_refuses_class_both_packed_and_aligned() {
    let hdr = indoc! {"
        #include <cstdint>
        struct __attribute__((packed, aligned(4))) Moved {
            int8_t b;
            int32_t x;
        };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Moved"],
        &format!("Type Moved {MISALIGNED_MESSAGE}"),
    );
}

/// The same with a base before the member, where the struct is written
/// without `repr(packed)` at all.
#[cfg(not(target_env = "msvc"))]
#[test]
fn test_pod_refuses_class_both_packed_and_aligned_with_a_base() {
    let hdr = indoc! {"
        #include <cstdint>
        struct Byte {
            int8_t b;
        };
        struct __attribute__((packed, aligned(8))) Moved : Byte {
            int32_t x;
        };
    "};
    run_test_expect_fail_with_error(
        "",
        hdr,
        quote! {},
        &[],
        &["Moved"],
        &format!("Type Moved {MISALIGNED_MESSAGE}"),
    );
}

/// Packing which moves no member leaves the class as Rust lays it out.
#[test]
fn test_pod_keeps_packed_class_whose_members_stay_aligned() {
    let hdr = indoc! {"
        #include <cstdint>
        #pragma pack(push, 1)
        struct alignas(4) Kept {
            int32_t x;
            int8_t b;
        };
        #pragma pack(pop)
        inline Kept make_kept() {
            Kept k;
            k.x = 42;
            k.b = 7;
            return k;
        }
    "};
    let rs = quote! {
        let k = ffi::make_kept();
        assert_eq!(k.x, 42);
        assert_eq!(k.b, 7);
    };
    // cl.exe says (C4324) that `Kept` is padded to its alignment, which is
    // the shape under test.
    run_test_ex(
        "",
        hdr,
        rs,
        directives_from_lists(&["make_kept"], &["Kept"], None),
        make_msvc_warning_scope(&[4324]),
        None,
        None,
    );
}

/// A packed class with no alignment of its own is written `repr(packed)`,
/// which puts its members where C++ does.
#[test]
fn test_pod_keeps_packed_class_without_its_own_alignment() {
    let hdr = indoc! {"
        #include <cstdint>
        #pragma pack(push, 1)
        struct Packed {
            int8_t b;
            int32_t x;
        };
        #pragma pack(pop)
        inline Packed make_packed() {
            Packed p;
            p.b = 7;
            p.x = 42;
            return p;
        }
    "};
    let rs = quote! {
        let p = ffi::make_packed();
        let x = p.x;
        assert_eq!(x, 42);
        assert_eq!(p.b, 7);
    };
    run_test("", hdr, rs, &["make_packed"], &["Packed"]);
}
const STRING_VIEW_REFERENCE_RETURN_HDR: &str = indoc! {"
    #include <cstdint>
    #include <string_view>
    struct Table {
        uint32_t cells[4];
    };
    inline const uint32_t& pick(const std::string_view& key) {
        static uint32_t found = 0;
        found = static_cast<uint32_t>(key.size());
        return found;
    }
    inline const uint32_t& pick_from(const Table& table, const std::string_view& key) {
        return table.cells[key.size() % 4];
    }
"};

/// A `const std::string_view&` parameter is built from the caller's bytes
/// for the one call, so a returned reference cannot borrow from it: with no
/// other reference parameter the function is bound as one returning a
/// reference to nothing it takes, and beside one the reference borrows from
/// that.
#[test]
fn test_reference_return_beside_string_view_parameter() {
    use crate::builder_modifiers::make_cpp17_adder;
    use autocxx_integration_tests::directives_from_lists;
    let rs = quote! {
        let table = ffi::Table { cells: [10, 11, 12, 13] };
        assert_eq!(*ffi::pick_from(&table, "ab"), 12);
        // Safety: `pick` returns a reference to a static.
        let found: &'static u32 = unsafe { ffi::pick("abc") };
        assert_eq!(*found, 3);
    };
    run_test_ex(
        "",
        STRING_VIEW_REFERENCE_RETURN_HDR,
        rs,
        directives_from_lists(&["pick", "pick_from"], &["Table"], None),
        make_cpp17_adder(),
        None,
        None,
    );
}

const STRING_VIEW_BY_VALUE_HDR: &str = indoc! {"
    #include <cstdint>
    #include <string_view>
    struct Table {
        uint32_t cells[4];
    };
    inline const uint32_t& pick_by_value(const Table& table, std::string_view key) {
        return table.cells[key.size() % 4];
    }
    inline const uint32_t& pick_alone(std::string_view key) {
        static uint32_t found = 0;
        found = static_cast<uint32_t>(key.size());
        return found;
    }
    inline const uint32_t& pick_over(const Table& table, uint32_t i) {
        return table.cells[i % 4];
    }
    inline const uint32_t& pick_over(const Table& other, const std::string_view& key) {
        return other.cells[key.size() % 4];
    }
"};

/// A `std::string_view` by value crosses the bridge as borrowed bytes too,
/// so it lends a returned reference no more than a `const&` one does; nor
/// does one in an overload a `returns_borrow_from!` directive does not
/// cover.
#[test]
fn test_reference_return_beside_string_view_by_value() {
    use crate::builder_modifiers::make_cpp17_adder;
    let rs = quote! {
        let table = ffi::Table { cells: [10, 11, 12, 13] };
        assert_eq!(*ffi::pick_by_value(&table, "ab"), 12);
        // Safety: `pick_alone` returns a reference to a static.
        let found: &'static u32 = unsafe { ffi::pick_alone("abc") };
        assert_eq!(*found, 3);
        assert_eq!(*ffi::pick_over(&table, 1), 11);
        assert_eq!(*ffi::pick_over1(&table, "abc"), 13);
    };
    run_test_ex(
        "",
        STRING_VIEW_BY_VALUE_HDR,
        rs,
        quote! {
            generate!("pick_by_value")
            generate!("pick_alone")
            generate!("pick_over")
            generate_pod!("Table")
            returns_borrow_from!("pick_over", "table")
        },
        make_cpp17_adder(),
        None,
        None,
    );
}

const PRELUDE_NAMES_HDR: &str = indoc! {"
    #include <cstdint>
    #include <functional>
    #include <stdexcept>
    #include <string_view>
    #include <vector>
    class Fn { public: uint32_t len() const { return 6; } };
    class Send { public: uint32_t len() const { return 7; } };
    class Sync { public: uint32_t len() const { return 8; } };
    namespace n {
    struct Item { uint32_t v; uint32_t value() const { return v; } };
    class Vec { public: uint32_t len() const { return 1; } };
    class Box { public: uint32_t len() const { return 2; } };
    class Option { public: uint32_t len() const { return 3; } };
    class Result { public: uint32_t len() const { return 4; } };
    class Some { public: uint32_t len() const { return 5; } };
    inline uint32_t view_len(std::string_view s) { return static_cast<uint32_t>(s.size()); }
    inline uint32_t checked(uint32_t v) {
        if (v == 0) throw std::runtime_error(\"zero\");
        return v;
    }
    inline std::vector<Item*> items() { static Item a{6}; return { &a }; }
    inline int32_t calls_twice(std::function<int32_t(int32_t)> f) { return f(f(1)); }
    inline int32_t apply(int32_t (*f)(int32_t), int32_t v) { return f(v); }
    } // namespace n
"};

/// Generated code spells the standard library types it uses in full, so a
/// C++ type named after one of them, in the namespace whose module the code
/// lands in or at the root, leaves it working.
#[test]
fn test_cpp_types_named_after_prelude_items() {
    use crate::builder_modifiers::make_cpp17_adder;
    let rs = quote! {
        assert_eq!(ffi::n::view_len("abcd"), 4);
        assert_eq!(ffi::n::view_len(::std::vec![1u8, 2u8]), 2);
        assert_eq!(ffi::n::view_len(::std::string::String::from("ab")), 2);
        assert_eq!(ffi::n::checked(7).ok(), ::core::option::Option::Some(7));
        assert!(ffi::n::checked(0).is_err());
        let items = ffi::n::items();
        assert_eq!(unsafe { (*items.get(0).expect("one item")).value() }, 6);
        assert_eq!(ffi::n::calls_twice(|x| x + 2), 5);
        assert_eq!(ffi::n::apply(|x| x * 3, 2), 6);
        assert_eq!(ffi::Fn::new().within_unique_ptr().len(), 6);
        assert_eq!(ffi::Send::new().within_unique_ptr().len(), 7);
        assert_eq!(ffi::Sync::new().within_unique_ptr().len(), 8);
        assert_eq!(ffi::n::Vec::new().within_unique_ptr().len(), 1);
        assert_eq!(ffi::n::Box::new().within_unique_ptr().len(), 2);
        assert_eq!(ffi::n::Option::new().within_unique_ptr().len(), 3);
        assert_eq!(ffi::n::Result::new().within_unique_ptr().len(), 4);
        assert_eq!(ffi::n::Some::new().within_unique_ptr().len(), 5);
    };
    run_test_ex(
        "",
        PRELUDE_NAMES_HDR,
        rs,
        quote! {
            generate!("n::view_len")
            generate!("n::checked")
            throws!("checked")
            generate!("n::items")
            generate!("n::calls_twice")
            generate!("n::apply")
            generate!("Fn")
            generate!("Send")
            generate!("Sync")
            generate!("n::Item")
            generate!("n::Vec")
            generate!("n::Box")
            generate!("n::Option")
            generate!("n::Result")
            generate!("n::Some")
        },
        make_cpp17_adder(),
        None,
        None,
    );
}
