// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! What the layout assertions in generated bindings call.
//!
//! Functions rather than an `assert!` written into the bindings, because the
//! message has to carry the size the Rust type came to, and a `const` panic
//! takes no formatting arguments: the text is put together here, a byte at a
//! time, which generated code repeated for every type would be a poor place
//! for.

/// Fail the build unless the Rust type generated for the C++ type `cpp_name`
/// is as many bytes wide as the C++ type is.
///
/// `rust` is `size_of` the generated type and `cpp` what clang measured when
/// it read the header.
pub const fn assert_size(cpp_name: &str, rust: usize, cpp: usize) {
    if rust != cpp {
        mismatch(cpp_name, "is ", rust, cpp);
    }
}

/// Fail the build unless the Rust type generated for the C++ type `cpp_name`
/// is aligned as the C++ type is.
pub const fn assert_align(cpp_name: &str, rust: usize, cpp: usize) {
    if rust != cpp {
        mismatch(cpp_name, "is aligned to ", rust, cpp);
    }
}

/// Fail the build unless the field of the Rust type generated for the C++
/// type `cpp_name` which holds the member `member` is at the offset C++ puts
/// the member at.
///
/// `rust` is `offset_of!` the field and `cpp` what clang measured when it read
/// the header, both in bytes.
pub const fn assert_offset(cpp_name: &str, member: &str, rust: usize, cpp: usize) {
    if rust != cpp {
        let mut message = Message::new();
        message.push("the Rust type autocxx generated for `");
        message.push(cpp_name);
        message.push("` puts its field for `");
        message.push(member);
        message.push("` at byte ");
        message.push_number(rust);
        message.push(" and the C++ type puts the member at byte ");
        message.push_number(cpp);
        message.push(
            ", by clang's measurement of the header. Rust reads and writes the \
             fields of a type it holds by value where the Rust type puts them, \
             so the two have to agree.",
        );
        remedy(&mut message, cpp_name);
        panic!("{}", message.as_str())
    }
}

/// Fail the build unless the field of the Rust type generated for the C++
/// type `cpp_name` which holds its base class `base` is where autocxx worked
/// out `repr(C)` puts it.
///
/// `rust` is `offset_of!` the field and `expected` the offset autocxx holds
/// the C++ compiler to for that base, both in bytes. clang reports no offset
/// for a base, so the C++ side is asked instead, and this keeps the number it
/// is asked about the one Rust uses.
pub const fn assert_base_offset(cpp_name: &str, base: &str, rust: usize, expected: usize) {
    if rust != expected {
        let mut message = Message::new();
        message.push("the Rust type autocxx generated for `");
        message.push(cpp_name);
        message.push("` puts its field for the base class `");
        message.push(base);
        message.push("` at byte ");
        message.push_number(rust);
        message.push(" and autocxx worked out byte ");
        message.push_number(expected);
        message.push(
            " for it, which is the offset the generated C++ holds the compiler \
             to. Rust reads and writes the base of a type it holds by value \
             where the Rust type puts it, so the two have to agree.",
        );
        remedy(&mut message, cpp_name);
        panic!("{}", message.as_str())
    }
}

/// Fail the build unless the accessors generated for the bitfield `member` of
/// the C++ type `cpp_name` read it from the bit C++ puts it at.
///
/// `rust` is the first bit the accessors read, counted from the start of the
/// object - the allocation unit's `offset_of!` in bits plus the accessors'
/// offset into it - and `cpp` the bit clang measured when it read the header.
pub const fn assert_bit_offset(cpp_name: &str, member: &str, rust: usize, cpp: usize) {
    if rust != cpp {
        let mut message = Message::new();
        message.push("the Rust type autocxx generated for `");
        message.push(cpp_name);
        message.push("` reads its bitfield `");
        message.push(member);
        message.push("` from bit ");
        message.push_number(rust);
        message.push(" and the C++ type puts it at bit ");
        message.push_number(cpp);
        message.push(
            ", by clang's measurement of the header. The two have to agree, or \
             the accessors read and write a neighbour's bits.",
        );
        remedy(&mut message, cpp_name);
        panic!("{}", message.as_str())
    }
}

const fn mismatch(cpp_name: &str, property: &str, rust: usize, cpp: usize) -> ! {
    let mut message = Message::new();
    message.push("the Rust type autocxx generated for `");
    message.push(cpp_name);
    message.push("` ");
    message.push(property);
    message.push_number(rust);
    message.push(" bytes and the C++ type ");
    message.push(property);
    message.push_number(cpp);
    message.push(
        ", by clang's measurement of the header. Rust owns storage sized and \
         aligned as the Rust type is and C++ constructs the object in it, so \
         the two have to agree.",
    );
    remedy(&mut message, cpp_name);
    panic!("{}", message.as_str())
}

/// What every layout message ends with: whose mistake it is, and how to build
/// in the meantime.
const fn remedy(message: &mut Message, cpp_name: &str) {
    message.push(
        " This is a layout autocxx got wrong rather than anything in your code: \
         please report it, with the declaration of `",
    );
    message.push(cpp_name);
    message.push("`. To build in the meantime keep the type out of the bindings with block!(\"");
    message.push(cpp_name);
    message.push("\"); the functions which name it go with it.");
}

/// Text put together in a `const fn`, where there is no `format!`.
struct Message {
    bytes: [u8; Self::CAPACITY],
    len: usize,
}

impl Message {
    /// Room for the fixed text and three copies of a name of two hundred
    /// bytes. A longer name is cut short rather than refused: the message
    /// still says what happened, and rustc points at the bindings it happened
    /// in.
    const CAPACITY: usize = 1280;

    const fn new() -> Self {
        Self {
            bytes: [0; Self::CAPACITY],
            len: 0,
        }
    }

    const fn push(&mut self, text: &str) {
        let text = text.as_bytes();
        let mut i = 0;
        while i < text.len() && self.len < Self::CAPACITY {
            self.bytes[self.len] = text[i];
            self.len += 1;
            i += 1;
        }
    }

    const fn push_number(&mut self, number: usize) {
        // `usize::MAX` is twenty digits where it is 64 bits wide.
        let mut digits = [0u8; 20];
        let mut count = 0;
        let mut rest = number;
        loop {
            digits[count] = b'0' + (rest % 10) as u8;
            count += 1;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        while count > 0 && self.len < Self::CAPACITY {
            count -= 1;
            self.bytes[self.len] = digits[count];
            self.len += 1;
        }
    }

    const fn as_str(&self) -> &str {
        let (mut written, _) = self.bytes.split_at(self.len);
        // Only whole `&str`s and ASCII digits were pushed, so the text is UTF-8
        // unless the capacity cut a character in half; back off to the
        // boundary before it.
        loop {
            if let Ok(text) = core::str::from_utf8(written) {
                return text;
            }
            (written, _) = written.split_at(written.len() - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agreeing_layouts_pass() {
        assert_size("ns::Thing", 48, 48);
        assert_align("ns::Thing", 8, 8);
    }

    #[test]
    #[should_panic(
        expected = "the Rust type autocxx generated for `ns::Thing` is 2 bytes and the C++ type is 48, by clang's"
    )]
    fn a_short_type_says_both_sizes() {
        assert_size("ns::Thing", 2, 48);
    }

    #[test]
    #[should_panic(
        expected = "the Rust type autocxx generated for `ns::Thing` is aligned to 4 bytes and the C++ type is aligned to 8, by"
    )]
    fn a_misaligned_type_says_both_alignments() {
        assert_align("ns::Thing", 4, 8);
    }

    #[test]
    #[should_panic(
        expected = "please report it, with the declaration of `ns::Thing`. To build in the meantime keep the type out of the bindings with block!(\"ns::Thing\"); the functions which name it go with it."
    )]
    fn the_message_says_what_to_do() {
        assert_size("ns::Thing", 2, 48);
    }

    #[test]
    fn agreeing_offsets_pass() {
        assert_offset("ns::Thing", "x", 4, 4);
    }

    #[test]
    #[should_panic(
        expected = "the Rust type autocxx generated for `ns::Thing` puts its field for `x` at byte 4 and the C++ type puts the member at byte 1, by clang's measurement of the header. Rust reads and writes the fields of a type it holds by value where the Rust type puts them, so the two have to agree. This is a layout autocxx got wrong"
    )]
    fn a_misplaced_field_says_both_offsets() {
        assert_offset("ns::Thing", "x", 4, 1);
    }

    #[test]
    #[should_panic(expected = "keep the type out of the bindings with block!(\"ns::Thing\")")]
    fn a_misplaced_field_says_what_to_do() {
        assert_offset("ns::Thing", "x", 4, 1);
    }

    #[test]
    fn agreeing_base_offsets_pass() {
        assert_base_offset("ns::Thing", "ns::Base", 8, 8);
    }

    #[test]
    #[should_panic(
        expected = "the Rust type autocxx generated for `ns::Thing` puts its field for the base class `ns::Base` at byte 8 and autocxx worked out byte 4 for it"
    )]
    fn a_misplaced_base_says_both_offsets() {
        assert_base_offset("ns::Thing", "ns::Base", 8, 4);
    }

    #[test]
    fn agreeing_bit_offsets_pass() {
        assert_bit_offset("ns::Thing", "b", 16, 16);
    }

    #[test]
    #[should_panic(
        expected = "the Rust type autocxx generated for `ns::Thing` reads its bitfield `b` from bit 3 and the C++ type puts it at bit 16"
    )]
    fn a_misplaced_bitfield_says_both_bits() {
        assert_bit_offset("ns::Thing", "b", 3, 16);
    }

    #[test]
    fn numbers_are_written_in_full() {
        let mut message = Message::new();
        message.push_number(0);
        message.push(" ");
        message.push_number(usize::MAX);
        assert_eq!(message.as_str(), format!("0 {}", usize::MAX));
    }

    #[test]
    fn a_name_too_long_to_fit_is_cut_at_a_character() {
        let mut message = Message::new();
        message.push(&"é".repeat(Message::CAPACITY));
        message.push_number(7);
        assert_eq!(message.as_str(), "é".repeat(Message::CAPACITY / 2));
        let mut message = Message::new();
        message.push("x");
        message.push(&"é".repeat(Message::CAPACITY));
        assert_eq!(
            message.as_str(),
            format!("x{}", "é".repeat((Message::CAPACITY - 1) / 2))
        );
    }
}
