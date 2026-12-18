// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Safe Rust which used to reach undefined behaviour through generated code.

use autocxx_integration_tests::{run_test, run_test_ex, run_test_expect_fail_with_error};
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

/// Bases in order of rising alignment are where Rust puts them.
#[test]
fn test_pod_keeps_bases_in_rising_alignment() {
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
        inline Both make_both() { return Both(); }
    "};
    let rs = quote! {
        let both = ffi::make_both();
        assert!(both._base.x);
        assert!(!both._base.y);
        assert_eq!(both._base_1.i, 1);
        assert_eq!(both._base_1.c, 4);
        assert_eq!(both.z, 5);
    };
    run_test("", hdr, rs, &["make_both"], &["Both"]);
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
