// Copyright 2021 Google LLC
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
};

use itertools::{Either, Itertools};
use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::Item;

use autocxx_integration_tests::{CodeChecker, CodeCheckerFns, TestError};

/// Generates a closure which can be used to ensure that the given symbol
/// is mentioned in the output and has documentation attached.
/// The idea is that this is what we do in cases where we can't generate code properly.
pub fn make_error_finder(error_symbol: &'static str) -> CodeChecker {
    Box::new(ErrorFinder(error_symbol))
}
struct ErrorFinder(&'static str);

impl CodeCheckerFns for ErrorFinder {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let ffi_items = find_ffi_items(rs)?;
        // Ensure there's some kind of struct entry for this symbol
        let error_item = ffi_items
            .into_iter()
            .find_map(|i| match i {
                Item::Struct(its) if its.ident == self.0 => Some(its),
                _ => None,
            })
            .ok_or_else(|| TestError::RsCodeExaminationFail("Couldn't find item".into()))?;
        // Ensure doc attribute
        error_item
            .attrs
            .into_iter()
            .find(|a| a.path().get_ident().as_ref().is_some_and(|p| *p == "doc"))
            .ok_or_else(|| TestError::RsCodeExaminationFail("Item had no docs".into()))?;
        Ok(())
    }
}

fn find_ffi_items(f: syn::File) -> Result<Vec<Item>, TestError> {
    let md = f
        .items
        .into_iter()
        .find_map(|i| match i {
            Item::Mod(itm) => Some(itm),
            _ => None,
        })
        .ok_or_else(|| TestError::RsCodeExaminationFail("No mods in file".into()))?;
    let mut items = Vec::new();
    find_all_non_mod_items(md, &mut items);
    Ok(items)
}

fn find_all_non_mod_items(md: syn::ItemMod, items: &mut Vec<Item>) {
    let (more_mods, mut these_items): (Vec<_>, Vec<_>) = md
        .content
        .into_iter()
        .flat_map(|(_, more_items)| more_items.into_iter())
        .partition_map(|i| match i {
            Item::Mod(itm) => Either::Left(itm),
            _ => Either::Right(i),
        });
    items.append(&mut these_items);
    for md in more_mods {
        find_all_non_mod_items(md, items);
    }
}

struct StringFinder(Vec<String>);

impl CodeCheckerFns for StringFinder {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let toks = rs.to_token_stream().to_string();
        for msg in &self.0 {
            if !toks.contains(msg) {
                return Err(TestError::RsCodeExaminationFail(format!(
                    "Couldn't find string '{msg}'"
                )));
            }
        }
        Ok(())
    }
}

/// Returns a code checker which simply hunts for a given string in the results
pub fn make_string_finder(error_texts: Vec<String>) -> CodeChecker {
    Box::new(StringFinder(error_texts))
}

struct StringAbsenceFinder(Vec<String>);

impl CodeCheckerFns for StringAbsenceFinder {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let toks = rs.to_token_stream().to_string();
        for msg in &self.0 {
            if toks.contains(msg) {
                return Err(TestError::RsCodeExaminationFail(format!(
                    "Unexpectedly found string '{msg}'"
                )));
            }
        }
        Ok(())
    }
}

/// Returns a code checker which insists the given strings are _not_ in the
/// generated Rust - for pinning down what we deliberately don't say.
pub fn make_string_absence_finder(texts: Vec<String>) -> CodeChecker {
    Box::new(StringAbsenceFinder(texts))
}

struct RustCodeFinder(Vec<TokenStream>);

impl CodeCheckerFns for RustCodeFinder {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let haystack = rs.to_token_stream().to_string();
        for msg in &self.0 {
            let needle = msg.to_string();
            if !haystack.contains(&needle) {
                return Err(TestError::RsCodeExaminationFail(format!(
                    "Couldn't find tokens '{needle}'"
                )));
            }
        }
        Ok(())
    }
}

/// Returns a code checker which hunts for the given Rust tokens in the output
pub fn make_rust_code_finder(code: Vec<TokenStream>) -> CodeChecker {
    Box::new(RustCodeFinder(code))
}

/// Searches generated C++ for strings we want to find, or want _not_ to find,
/// or both.
pub struct CppMatcher<'a> {
    positive_matches: &'a [&'a str],
    negative_matches: &'a [&'a str],
}

impl<'a> CppMatcher<'a> {
    pub(crate) const fn new(
        positive_matches: &'a [&'a str],
        negative_matches: &'a [&'a str],
    ) -> Self {
        Self {
            positive_matches,
            negative_matches,
        }
    }
}

impl CodeCheckerFns for CppMatcher<'_> {
    fn check_cpp(&self, cpp: &[PathBuf]) -> Result<(), TestError> {
        let mut positives_needed = self.positive_matches.to_vec();
        for filename in cpp {
            let file = File::open(filename).unwrap();
            let lines = BufReader::new(file).lines();
            for l in lines.map_while(Result::ok) {
                if self.negative_matches.iter().any(|neg| l.contains(neg)) {
                    return Err(TestError::CppCodeExaminationFail);
                }
                positives_needed.retain(|pos| !l.contains(pos));
            }
        }
        if positives_needed.is_empty() {
            Ok(())
        } else {
            Err(TestError::CppCodeExaminationFail)
        }
    }
}

/// Exactly one of two texts appears in the generated C++.
struct CppExactlyOneOf(&'static str, &'static str);

impl CodeCheckerFns for CppExactlyOneOf {
    fn check_cpp(&self, cpp: &[PathBuf]) -> Result<(), TestError> {
        let mut text = String::new();
        for filename in cpp {
            text.push_str(
                &std::fs::read_to_string(filename)
                    .map_err(|_| TestError::CppCodeExaminationFail)?,
            );
        }
        if text.contains(self.0) == text.contains(self.1) {
            Err(TestError::CppCodeExaminationFail)
        } else {
            Ok(())
        }
    }
}

/// Returns a code checker which insists that the generated C++ holds
/// exactly one of `first` and `second`: for an outcome which depends on
/// what the libclang reading the headers reports.
pub fn make_cpp_exactly_one_of(first: &'static str, second: &'static str) -> CodeChecker {
    Box::new(CppExactlyOneOf(first, second))
}

/// Runs several checkers over the generated code, and stops there rather than
/// letting the harness build it.
///
/// For fixtures whose C++ is the thing under test - because writing it is
/// exactly what a compiler diagnoses, or because it can't be compiled here for
/// some other reason - what autocxx generated is the whole answer, so check
/// that and go no further. Suppressing the compiler's diagnostic to get the
/// build through would be hiding a warning that is telling the truth.
struct WithoutBuilding(Vec<CodeChecker>);

impl CodeCheckerFns for WithoutBuilding {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        for checker in &self.0 {
            checker.check_rust(rs.clone())?;
        }
        Ok(())
    }

    fn check_cpp(&self, cpp: &[PathBuf]) -> Result<(), TestError> {
        for checker in &self.0 {
            checker.check_cpp(cpp)?;
        }
        Ok(())
    }

    fn skip_build(&self) -> bool {
        true
    }
}

/// Returns a code checker which applies all of `checkers` to the generated
/// code and then skips the build. See [`WithoutBuilding`].
pub fn make_checks_without_building(checkers: Vec<CodeChecker>) -> CodeChecker {
    Box::new(WithoutBuilding(checkers))
}

/// Several checkers over the generated code, with the build still happening
/// afterwards - for a test which wants to say more than one thing about the
/// generated code *and* watch it run.
struct AllOf(Vec<CodeChecker>);

impl CodeCheckerFns for AllOf {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        for checker in &self.0 {
            checker.check_rust(rs.clone())?;
        }
        Ok(())
    }

    fn check_cpp(&self, cpp: &[PathBuf]) -> Result<(), TestError> {
        for checker in &self.0 {
            checker.check_cpp(cpp)?;
        }
        Ok(())
    }
}

/// Returns a code checker which applies all of `checkers` and then builds. See
/// [`AllOf`].
pub fn make_checks(checkers: Vec<CodeChecker>) -> CodeChecker {
    Box::new(AllOf(checkers))
}

/// Finds each `&mut *p` in the generated Rust whose `p` is spelled as a cast
/// of a reference to a raw pointer (`ptr::from_ref`, `cast_mut`, `as *mut`):
/// unless the pointee is zero-sized, such a `&mut` has no right to write.
/// rustc's `invalid_reference_casting` lint stopped flagging this for
/// zero-sized and interior-mutable types, so a newer toolchain builds what an
/// older one rejects. Only the spelling is seen: a pointer bound to a variable
/// first is not followed, and any `as *mut` counts.
struct SharedToUniqueCasts(Vec<String>);

impl SharedToUniqueCasts {
    fn is_cast_from_shared(expr: &syn::Expr) -> bool {
        let text = expr.to_token_stream().to_string();
        ["from_ref", "cast_mut", "as * mut"]
            .iter()
            .any(|cast| text.contains(cast))
    }

    fn without_parens(mut expr: &syn::Expr) -> &syn::Expr {
        while let syn::Expr::Paren(paren) = expr {
            expr = &paren.expr;
        }
        expr
    }
}

impl<'ast> syn::visit::Visit<'ast> for SharedToUniqueCasts {
    fn visit_expr_reference(&mut self, reference: &'ast syn::ExprReference) {
        if reference.mutability.is_some() {
            if let syn::Expr::Unary(unary) = Self::without_parens(&reference.expr) {
                if matches!(unary.op, syn::UnOp::Deref(_)) && Self::is_cast_from_shared(&unary.expr)
                {
                    self.0.push(reference.to_token_stream().to_string());
                }
            }
        }
        syn::visit::visit_expr_reference(self, reference);
    }
}

struct NoSharedToUniqueCast;

impl CodeCheckerFns for NoSharedToUniqueCast {
    fn check_rust(&self, rs: syn::File) -> Result<(), TestError> {
        let mut casts = SharedToUniqueCasts(Vec::new());
        syn::visit::Visit::visit_file(&mut casts, &rs);
        if casts.0.is_empty() {
            Ok(())
        } else {
            Err(TestError::RsCodeExaminationFail(format!(
                "a `&mut` made from a shared reference: {}",
                casts.0.join("; ")
            )))
        }
    }
}

/// Returns a code checker which refuses generated Rust spelling a `&mut` as a
/// cast of a shared reference. See [`SharedToUniqueCasts`].
pub fn make_no_shared_to_unique_cast_checker() -> CodeChecker {
    Box::new(NoSharedToUniqueCast)
}

pub struct NoSystemHeadersChecker;

impl CodeCheckerFns for NoSystemHeadersChecker {
    fn check_cpp(&self, cpp: &[PathBuf]) -> Result<(), TestError> {
        for filename in cpp {
            let file = File::open(filename).unwrap();
            if BufReader::new(file)
                .lines()
                .any(|l| l.as_ref().unwrap().starts_with("#include <"))
            {
                return Err(TestError::CppCodeExaminationFail);
            }
        }
        Ok(())
    }
    fn skip_build(&self) -> bool {
        true
    }
}
