// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! Rewrites of the generated Rust which change nothing about what it does,
//! so that it compiles without warnings under stricter lints than rustc's
//! defaults.

use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::{
    parse_quote, visit_mut::VisitMut, BinOp, Block, Expr, ExprCall, ImplItemFn, Item, ItemFn,
    ItemMod, ReturnType, Stmt,
};

/// Ends each unit-valued call, assignment or macro at the tail of a function
/// returning `()` with a semicolon, looking into a trailing `unsafe` block.
/// A `#[cxx::bridge]` module is left alone: cxx reads it, and it holds no
/// bodies.
pub(super) fn end_unit_tails(items: &mut [Item]) {
    struct Tails;
    impl VisitMut for Tails {
        fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
            if !is_cxx_bridge(m) {
                syn::visit_mut::visit_item_mod_mut(self, m);
            }
        }
        fn visit_item_fn_mut(&mut self, f: &mut ItemFn) {
            if matches!(f.sig.output, ReturnType::Default) {
                end_tail(&mut f.block);
            }
            syn::visit_mut::visit_item_fn_mut(self, f);
        }
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if matches!(f.sig.output, ReturnType::Default) {
                end_tail(&mut f.block);
            }
            syn::visit_mut::visit_impl_item_fn_mut(self, f);
        }
        fn visit_block_mut(&mut self, block: &mut Block) {
            // An assignment is `()` wherever it stands.
            if let Some(Stmt::Expr(expr, semi @ None)) = block.stmts.last_mut() {
                if is_assignment(expr) {
                    *semi = Some(Default::default());
                }
            }
            syn::visit_mut::visit_block_mut(self, block);
        }
        fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
            // `moveit::new::by_raw` takes a closure returning `()`.
            if path_ends_with(&call.func, "by_raw") {
                for arg in &mut call.args {
                    if let Expr::Closure(closure) = arg {
                        if let Expr::Block(body) = &mut *closure.body {
                            end_tail(&mut body.block);
                        }
                    }
                }
            }
            syn::visit_mut::visit_expr_call_mut(self, call);
        }
    }
    for item in items {
        Tails.visit_item_mut(item);
    }
}

fn is_cxx_bridge(m: &ItemMod) -> bool {
    m.attrs
        .iter()
        .any(|attr| attr.path().to_token_stream().to_string() == "cxx :: bridge")
}

fn end_tail(block: &mut Block) {
    let Some(Stmt::Expr(expr, semi @ None)) = block.stmts.last_mut() else {
        return;
    };
    match expr {
        Expr::Unsafe(inner) => end_tail(&mut inner.block),
        Expr::Block(inner) => end_tail(&mut inner.block),
        Expr::If(inner) => {
            end_tail(&mut inner.then_branch);
            if let Some((_, else_branch)) = &mut inner.else_branch {
                if let Expr::Block(else_block) = &mut **else_branch {
                    end_tail(&mut else_block.block);
                }
            }
        }
        Expr::Match(inner) => end_arms(inner),
        Expr::Call(_) | Expr::MethodCall(_) | Expr::Macro(_) => {
            *semi = Some(Default::default());
        }
        _ if is_assignment(expr) => *semi = Some(Default::default()),
        _ => {}
    }
}

fn end_arms(matched: &mut syn::ExprMatch) {
    for arm in &mut matched.arms {
        match &mut *arm.body {
            Expr::Block(body) => end_tail(&mut body.block),
            Expr::Match(inner) => end_arms(inner),
            body @ (Expr::Call(_) | Expr::MethodCall(_) | Expr::Macro(_)) => {
                *body = parse_quote! { { #body; } };
                arm.comma = None;
            }
            _ => {}
        }
    }
}

fn is_assignment(expr: &Expr) -> bool {
    match expr {
        Expr::Assign(_) => true,
        Expr::Binary(binary) => is_compound_assignment(&binary.op),
        _ => false,
    }
}

fn path_ends_with(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Path(path) if path.path.segments.last().is_some_and(|seg| seg.ident == name))
}

const fn is_compound_assignment(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::AddAssign(_)
            | BinOp::SubAssign(_)
            | BinOp::MulAssign(_)
            | BinOp::DivAssign(_)
            | BinOp::RemAssign(_)
            | BinOp::BitXorAssign(_)
            | BinOp::BitAndAssign(_)
            | BinOp::BitOrAssign(_)
            | BinOp::ShlAssign(_)
            | BinOp::ShrAssign(_)
    )
}

/// Puts the body of each `unsafe fn` bindgen wrote around one of its extern
/// functions into an `unsafe` block, which is where an unsafe call belongs
/// once `unsafe_op_in_unsafe_fn` applies. The call is what makes the body
/// unsafe, so the block always has an unsafe operation to cover.
pub(super) fn wrap_unsafe_calls_in_bindgen_fns(bindgen_mod: &mut ItemMod) {
    struct Wrap;
    impl VisitMut for Wrap {
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if matches!(f.sig.safety, syn::Safety::Unsafe(_))
                && !is_one_unsafe_block(&f.block)
                && calls_extern(&f.block)
            {
                let stmts = std::mem::take(&mut f.block.stmts);
                f.block.stmts = vec![Stmt::Expr(parse_quote! { unsafe { #(#stmts)* } }, None)];
            }
        }
    }
    Wrap.visit_item_mod_mut(bindgen_mod);
}

fn is_one_unsafe_block(block: &Block) -> bool {
    matches!(block.stmts.as_slice(), [Stmt::Expr(Expr::Unsafe(_), None)])
}

/// Whether the body makes one of the unsafe calls bindgen's helpers make: one
/// of its extern functions, all of which carry the suffix the `item_name`
/// parse callback gives them, or the slice constructors of its incomplete
/// array field.
fn calls_extern(block: &Block) -> bool {
    let tokens: TokenStream = block.to_token_stream();
    let text = tokens.to_string();
    ["_bindgen_original", "from_raw_parts"]
        .iter()
        .any(|call| text.contains(call))
}

/// Writes bindgen's bitfield storage arithmetic the way clippy asks for:
/// `(n + 7) / 8` as `n.div_ceil(8)`, and `ptr.offset(i as isize)` with a
/// `usize` index as `ptr.add(i)`. Only inside `__BindgenBitfieldUnit`, whose
/// offsets and widths are all `usize`.
pub(super) fn tidy_bitfield_unit(bindgen_mod: &mut ItemMod) {
    struct Unit;
    impl VisitMut for Unit {
        fn visit_item_impl_mut(&mut self, imp: &mut syn::ItemImpl) {
            if imp
                .self_ty
                .to_token_stream()
                .to_string()
                .contains("__BindgenBitfieldUnit")
            {
                Arithmetic.visit_item_impl_mut(imp);
            }
        }
    }
    struct Arithmetic;
    impl VisitMut for Arithmetic {
        fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
            // `debug_assert!` arguments are expressions too.
            if mac.path.is_ident("debug_assert") {
                if let Ok(mut args) = mac.parse_body_with(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                ) {
                    for arg in &mut args {
                        self.visit_expr_mut(arg);
                    }
                    mac.tokens = args.to_token_stream();
                }
            }
        }
        fn visit_expr_mut(&mut self, expr: &mut Expr) {
            syn::visit_mut::visit_expr_mut(self, expr);
            if let Some(dividend) = rounded_up_eighths(expr) {
                *expr = parse_quote! { (#dividend).div_ceil(8) };
            } else if let Expr::MethodCall(call) = expr {
                if call.method == "offset" && call.args.len() == 1 {
                    if let Some(Expr::Cast(cast)) = call.args.first() {
                        if cast.ty.to_token_stream().to_string() == "isize" {
                            let index = (*cast.expr).clone();
                            call.method = syn::Ident::new("add", call.method.span());
                            call.args = std::iter::once(index).collect();
                        }
                    }
                }
            }
        }
    }
    Unit.visit_item_mod_mut(bindgen_mod);
}

/// `n` where `expr` is `(n + 7) / 8`.
fn rounded_up_eighths(expr: &Expr) -> Option<Expr> {
    let Expr::Binary(div) = expr else {
        return None;
    };
    if !matches!(div.op, BinOp::Div(_)) || !is_int_literal(&div.right, "8") {
        return None;
    }
    let Expr::Paren(sum) = &*div.left else {
        return None;
    };
    let Expr::Binary(add) = &*sum.expr else {
        return None;
    };
    if !matches!(add.op, BinOp::Add(_)) || !is_int_literal(&add.right, "7") {
        return None;
    }
    Some((*add.left).clone())
}

fn is_int_literal(expr: &Expr, value: &str) -> bool {
    matches!(expr, Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(int), .. }) if int.base10_digits() == value)
}
