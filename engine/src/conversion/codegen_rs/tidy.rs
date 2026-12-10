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

use indexmap::set::IndexSet as HashSet;
use proc_macro2::TokenStream;
use quote::ToTokens;
use syn::{
    parse_quote, visit_mut::VisitMut, BinOp, Block, Expr, ExprCall, ForeignItem, ImplItem,
    ImplItemFn, Item, ItemFn, ItemMod, ReturnType, Stmt,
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
                    *semi = Some(syn::token::Semi::default());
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

pub(super) fn is_cxx_bridge(m: &ItemMod) -> bool {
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
            *semi = Some(syn::token::Semi::default());
        }
        _ if is_assignment(expr) => *semi = Some(syn::token::Semi::default()),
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

const fn is_assignment(expr: &Expr) -> bool {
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
    struct Wrap {
        externs: HashSet<String>,
    }
    impl VisitMut for Wrap {
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if matches!(f.sig.safety, syn::Safety::Unsafe(_))
                && !is_one_unsafe_block(&f.block)
                && calls_extern(&f.block, &self.externs)
            {
                let stmts = std::mem::take(&mut f.block.stmts);
                f.block.stmts = vec![Stmt::Expr(parse_quote! { unsafe { #(#stmts)* } }, None)];
            }
        }
    }
    let mut externs = HashSet::new();
    if let Some((_, items)) = &bindgen_mod.content {
        collect_extern_fn_names(items, &mut externs);
    }
    Wrap { externs }.visit_item_mod_mut(bindgen_mod);
}

const fn is_one_unsafe_block(block: &Block) -> bool {
    matches!(block.stmts.as_slice(), [Stmt::Expr(Expr::Unsafe(_), None)])
}

fn collect_extern_fn_names(items: &[Item], names: &mut HashSet<String>) {
    for item in items {
        match item {
            Item::ForeignMod(foreign) => {
                names.extend(foreign.items.iter().filter_map(|item| match item {
                    ForeignItem::Fn(f) => Some(f.sig.ident.to_string()),
                    _ => None,
                }));
            }
            Item::Mod(ItemMod {
                content: Some((_, items)),
                ..
            }) => collect_extern_fn_names(items, names),
            _ => {}
        }
    }
}

/// Whether the body makes one of the unsafe calls bindgen's helpers make: one
/// of its extern functions, all of which but `operator=`'s carry the suffix
/// the `item_name` parse callback gives them, or the slice constructors of its
/// incomplete array field.
fn calls_extern(block: &Block, externs: &HashSet<String>) -> bool {
    struct Calls<'a> {
        externs: &'a HashSet<String>,
        found: bool,
    }
    impl VisitMut for Calls<'_> {
        fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
            if let Expr::Path(callee) = call.func.as_ref() {
                if let Some(name) = callee.path.segments.last() {
                    self.found |= self.externs.contains(&name.ident.to_string());
                }
            }
            syn::visit_mut::visit_expr_call_mut(self, call);
        }
    }
    let text = block.to_token_stream().to_string();
    if ["_bindgen_original", "from_raw_parts"]
        .iter()
        .any(|call| text.contains(call))
    {
        return true;
    }
    let mut calls = Calls {
        externs,
        found: false,
    };
    // Only the mutable visitor of `syn` is enabled, hence the copy.
    calls.visit_block_mut(&mut block.clone());
    calls.found
}

/// Writes bindgen's bitfield storage arithmetic the way clippy asks for:
/// `(n + 7) / 8` as `n.div_ceil(8)`, `ptr.offset(i as isize)` with a
/// `usize` index as `ptr.add(i)`, and a masking `if` followed by another `if`
/// as one assignment (see [`mask_unconditionally`]). Only inside
/// `__BindgenBitfieldUnit`, whose offsets and widths are all `usize`.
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
        fn visit_block_mut(&mut self, block: &mut Block) {
            syn::visit_mut::visit_block_mut(self, block);
            mask_unconditionally(block);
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

/// Rewrites `if c { v &= m; }` as `v &= if c { m } else { !0 };` where the
/// next statement is an `if` or a block too. The generated code is one line,
/// and clippy reads `} if` on one line as an `else` left out
/// (`possible_missing_else`). Masking with all ones changes nothing.
fn mask_unconditionally(block: &mut Block) {
    for next in 1..block.stmts.len() {
        let next_is_if_or_block = matches!(
            block.stmts.get(next),
            Some(Stmt::Expr(Expr::If(_) | Expr::Block(_), _))
        );
        let Some(stmt) = block.stmts.get_mut(next - 1) else {
            continue;
        };
        let Stmt::Expr(Expr::If(masking), None) = &*stmt else {
            continue;
        };
        if !next_is_if_or_block || masking.else_branch.is_some() {
            continue;
        }
        let [Stmt::Expr(Expr::Binary(assign), Some(_))] = masking.then_branch.stmts.as_slice()
        else {
            continue;
        };
        if !matches!(assign.op, BinOp::BitAndAssign(_)) {
            continue;
        }
        let (target, mask, cond) = (&assign.left, &assign.right, &masking.cond);
        let rewritten = parse_quote! { #target &= if #cond { #mask } else { !0 }; };
        *stmt = rewritten;
    }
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

/// Drops a function's only lifetime parameter where Rust's elision rules
/// would give every output the same one: it is named by exactly one input,
/// which is the receiver or the sole input holding a reference, and the
/// function has no other generic parameters.
///
/// In the cxx bridge it is dropped only from a receiver which is the sole
/// input holding a reference. cxx before 1.0.179 cannot elide one on any other
/// input naming an extern type (dtolnay/cxx#1024), and a receiver beside other
/// references keeps the lifetime `returns_borrow_from!` wrote to say which
/// input the result borrows; either keeps it and allows
/// `clippy::needless_lifetimes`.
pub(super) fn elide_single_lifetimes(items: &mut [Item]) {
    struct Elide;
    impl VisitMut for Elide {
        fn visit_item_fn_mut(&mut self, f: &mut ItemFn) {
            if !f.block.to_token_stream().to_string().contains('\'') {
                if let Some(elidable) = elidable_lifetime(&f.sig) {
                    strip_lifetime(&mut f.sig, &elidable.lifetime);
                }
            }
            syn::visit_mut::visit_item_fn_mut(self, f);
        }
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if !f.block.to_token_stream().to_string().contains('\'') {
                if let Some(elidable) = elidable_lifetime(&f.sig) {
                    strip_lifetime(&mut f.sig, &elidable.lifetime);
                }
            }
            syn::visit_mut::visit_impl_item_fn_mut(self, f);
        }
        fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
            if is_cxx_bridge(m) {
                Bridge.visit_item_mod_mut(m);
            } else {
                syn::visit_mut::visit_item_mod_mut(self, m);
            }
        }
    }
    struct Bridge;
    impl VisitMut for Bridge {
        fn visit_item_foreign_mod_mut(&mut self, foreign: &mut syn::ItemForeignMod) {
            if foreign
                .abi
                .name
                .as_ref()
                .is_some_and(|name| name.value() == "C++")
            {
                syn::visit_mut::visit_item_foreign_mod_mut(self, foreign);
            }
        }
        fn visit_foreign_item_fn_mut(&mut self, f: &mut syn::ForeignItemFn) {
            match elidable_lifetime(&f.sig) {
                Some(Elidable {
                    lifetime,
                    named_by_receiver: true,
                    others_borrow: false,
                }) => strip_lifetime(&mut f.sig, &lifetime),
                Some(_) => f
                    .attrs
                    .push(parse_quote! { #[allow(clippy::needless_lifetimes)] }),
                None => {}
            }
        }
    }
    for item in items {
        Elide.visit_item_mut(item);
    }
}

/// A lifetime parameter which elision would put back where it is.
struct Elidable {
    lifetime: syn::Lifetime,
    named_by_receiver: bool,
    others_borrow: bool,
}

fn elidable_lifetime(sig: &syn::Signature) -> Option<Elidable> {
    let params: Vec<_> = sig.generics.params.iter().collect();
    let [syn::GenericParam::Lifetime(only)] = params.as_slice() else {
        return None;
    };
    if sig.generics.where_clause.is_some() || !only.bounds.is_empty() {
        return None;
    }
    let lifetime = only.lifetime.clone();
    let mentions = |tokens: TokenStream| {
        tokens.to_string().split_whitespace().any(|word| {
            word.trim_matches(|c: char| !(c == '\'' || c.is_alphanumeric() || c == '_'))
                == lifetime.to_string()
        })
    };
    let holding: Vec<&syn::FnArg> = sig
        .inputs
        .iter()
        .filter(|arg| mentions(arg.to_token_stream()))
        .collect();
    let [named] = holding.as_slice() else {
        return None;
    };
    // An `impl Trait` input's lifetime cannot be elided on stable Rust.
    if named.to_token_stream().to_string().contains("impl ") {
        return None;
    }
    let named_by_receiver = match named {
        syn::FnArg::Receiver(_) => true,
        syn::FnArg::Typed(pat) => {
            matches!(&*pat.pat, syn::Pat::Ident(ident) if ident.ident == "self")
        }
    };
    let others_borrow = sig
        .inputs
        .iter()
        .filter(|arg| !mentions(arg.to_token_stream()))
        .any(|arg| {
            let text = arg.to_token_stream().to_string();
            text.contains('&') || text.contains('\'')
        });
    if !named_by_receiver && others_borrow {
        return None;
    }
    Some(Elidable {
        lifetime,
        named_by_receiver,
        others_borrow,
    })
}

fn strip_lifetime(sig: &mut syn::Signature, lifetime: &syn::Lifetime) {
    struct Strip<'l>(&'l syn::Lifetime);
    impl VisitMut for Strip<'_> {
        fn visit_type_reference_mut(&mut self, r: &mut syn::TypeReference) {
            if r.lifetime.as_ref() == Some(self.0) {
                r.lifetime = None;
            }
            syn::visit_mut::visit_type_reference_mut(self, r);
        }
        fn visit_lifetime_mut(&mut self, l: &mut syn::Lifetime) {
            if l == self.0 {
                *l = syn::Lifetime::new("'_", l.apostrophe);
            }
        }
    }

    for input in &mut sig.inputs {
        Strip(lifetime).visit_fn_arg_mut(input);
    }
    Strip(lifetime).visit_return_type_mut(&mut sig.output);
    sig.generics.params.clear();
    sig.generics.lt_token = None;
    sig.generics.gt_token = None;
}

/// Gives each exported `unsafe fn` without one a `# Safety` section
/// (`clippy::missing_safety_doc`): the public functions of inherent impls,
/// public traits and the modules, and the cxx bridge's C++ declarations,
/// whose docs cxx copies onto what it generates. In bindgen's module only the
/// impls of types re-exported from it are reached, and in the bridge only
/// methods and re-exported functions: the rest is private to the bindings.
pub(super) fn document_unsafe_fns(items: &mut [Item], every_call_unsafe: bool) {
    struct Document<'a> {
        every_call_unsafe: bool,
        reexported: &'a HashSet<String>,
        in_bindgen: bool,
    }
    impl VisitMut for Document<'_> {
        fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
            let was_in_bindgen = self.in_bindgen;
            // The private module, not a C++ namespace called `bindgen`.
            self.in_bindgen |= m.ident == "bindgen" && matches!(m.vis, syn::Visibility::Inherited);
            syn::visit_mut::visit_item_mod_mut(self, m);
            self.in_bindgen = was_in_bindgen;
        }
        fn visit_item_fn_mut(&mut self, f: &mut ItemFn) {
            if is_pub(&f.vis) && !self.in_bindgen {
                document(&mut f.attrs, &f.sig, self.every_call_unsafe);
            }
            syn::visit_mut::visit_item_fn_mut(self, f);
        }
        fn visit_item_impl_mut(&mut self, imp: &mut syn::ItemImpl) {
            let exported = !self.in_bindgen
                || matches!(&*imp.self_ty, syn::Type::Path(path)
                    if path.path.segments.last().is_some_and(
                        |seg| self.reexported.contains(&seg.ident.to_string())));
            if imp.trait_.is_none() && exported {
                for item in &mut imp.items {
                    if let ImplItem::Fn(f) = item {
                        if is_pub(&f.vis) {
                            document(&mut f.attrs, &f.sig, self.every_call_unsafe);
                        }
                    }
                }
            }
            syn::visit_mut::visit_item_impl_mut(self, imp);
        }
        fn visit_item_trait_mut(&mut self, t: &mut syn::ItemTrait) {
            if is_pub(&t.vis) {
                for item in &mut t.items {
                    if let syn::TraitItem::Fn(f) = item {
                        document(&mut f.attrs, &f.sig, self.every_call_unsafe);
                    }
                }
            }
            syn::visit_mut::visit_item_trait_mut(self, t);
        }
        fn visit_item_foreign_mod_mut(&mut self, foreign: &mut syn::ItemForeignMod) {
            // bindgen's own extern blocks hold no `unsafe fn`; only the
            // bridge's C++ declarations are reached here.
            for item in &mut foreign.items {
                let syn::ForeignItem::Fn(f) = item else {
                    continue;
                };
                let is_method = match f.sig.inputs.first() {
                    Some(syn::FnArg::Receiver(_)) => true,
                    Some(syn::FnArg::Typed(pat)) => {
                        matches!(&*pat.pat, syn::Pat::Ident(ident) if ident.ident == "self")
                    }
                    None => false,
                };
                if is_pub(&f.vis)
                    && matches!(f.sig.safety, syn::Safety::Unsafe(_))
                    && (is_method || self.reexported.contains(&f.sig.ident.to_string()))
                {
                    document(&mut f.attrs, &f.sig, self.every_call_unsafe);
                    // cxx writes the docs out again with spans of its own,
                    // and clippy does not read docs a macro wrote.
                    f.attrs
                        .push(parse_quote! { #[allow(clippy::missing_safety_doc)] });
                }
            }
        }
    }
    let reexported = reexported_names(items);
    let mut visitor = Document {
        every_call_unsafe,
        reexported: &reexported,
        in_bindgen: false,
    };
    for item in items {
        visitor.visit_item_mut(item);
    }
}

/// The original name of everything any `use` in `items` brings in.
fn reexported_names(items: &mut [Item]) -> HashSet<String> {
    struct Names(HashSet<String>);
    impl Names {
        fn add(&mut self, tree: &syn::UseTree) {
            match tree {
                syn::UseTree::Path(path) => self.add(&path.tree),
                syn::UseTree::Name(name) => {
                    self.0.insert(name.ident.to_string());
                }
                syn::UseTree::Rename(rename) => {
                    self.0.insert(rename.ident.to_string());
                }
                syn::UseTree::Glob(_) => {}
                syn::UseTree::Group(group) => {
                    for tree in &group.items {
                        self.add(tree);
                    }
                }
            }
        }
    }
    impl VisitMut for Names {
        fn visit_item_use_mut(&mut self, item: &mut syn::ItemUse) {
            self.add(&item.tree);
        }
    }
    let mut names = Names(HashSet::new());
    for item in items {
        names.visit_item_mut(item);
    }
    names.0
}

const fn is_pub(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}

/// Adds the section unless `sig` is safe or the docs have one already.
fn document(attrs: &mut Vec<syn::Attribute>, sig: &syn::Signature, every_call_unsafe: bool) {
    if !matches!(sig.safety, syn::Safety::Unsafe(_)) {
        return;
    }
    let docs: Vec<String> = attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .map(|attr| attr.meta.to_token_stream().to_string())
        .collect();
    if docs.iter().any(|doc| doc.contains("# Safety")) {
        return;
    }
    let separator = if docs.is_empty() { "" } else { "\n" };
    let section = format!(
        "{separator} # Safety\n\n {}",
        safety_text(sig, every_call_unsafe)
    );
    attrs.push(parse_quote! { #[doc = #section] });
}

/// What the section says. Never the whole contract, which is the C++ API's
/// and which autocxx cannot see: the obligation to meet it, and what made
/// this function `unsafe` where the signature or name shows it.
fn safety_text(sig: &syn::Signature, every_call_unsafe: bool) -> String {
    let pointers: Vec<String> = sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            syn::FnArg::Typed(pat) if holds_raw_pointer(&pat.ty) => {
                Some(format!("`{}`", pat.pat.to_token_stream()))
            }
            _ => None,
        })
        .collect();
    let by_bindgen = sig
        .ident
        .to_string()
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .ends_with("_bindgen_original");
    let arguments = match pointers.as_slice() {
        [] => String::new(),
        [only] => format!(" (raw pointer {only} included)"),
        [init @ .., last] => format!(" (raw pointers {} and {last} included)", init.join(", ")),
    };
    let reason = if !pointers.is_empty() {
        ""
    } else if by_bindgen {
        " It is bindgen's binding, which autocxx does not use."
    } else if every_call_unsafe {
        " The `safety!` policy makes every C++ call `unsafe`."
    } else {
        ""
    };
    format!(
        "Rust cannot check this function's requirements, such as the ownership and lifetime \
         of its arguments{arguments}; the caller must meet them.{reason}"
    )
}

/// Whether `ty` is or contains a raw pointer, other than in the signature of
/// a function pointer.
fn holds_raw_pointer(ty: &syn::Type) -> bool {
    struct Find(bool);
    impl VisitMut for Find {
        fn visit_type_ptr_mut(&mut self, _: &mut syn::TypePtr) {
            self.0 = true;
        }
        fn visit_type_fn_ptr_mut(&mut self, _: &mut syn::TypeFnPtr) {}
    }
    let mut find = Find(false);
    find.visit_type_mut(&mut ty.clone());
    find.0
}

/// Spells an inherent or trait impl's own type as `Self` in the signatures of
/// its functions and in the type of its constants, where it is written out
/// exactly as the impl names it. Impls with generic parameters are left
/// alone, as is the cxx bridge.
pub(super) fn self_in_impls(items: &mut [Item]) {
    struct Impls;
    impl VisitMut for Impls {
        fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
            if !is_cxx_bridge(m) {
                syn::visit_mut::visit_item_mod_mut(self, m);
            }
        }
        fn visit_item_impl_mut(&mut self, imp: &mut syn::ItemImpl) {
            if imp.generics.params.is_empty() {
                if let syn::Type::Path(path) = &*imp.self_ty {
                    let generic = path
                        .path
                        .segments
                        .iter()
                        .any(|seg| !seg.arguments.is_none());
                    if path.qself.is_none() && !generic {
                        let written = imp.self_ty.to_token_stream().to_string();
                        let mut to_self = ToSelf(&written);
                        for item in &mut imp.items {
                            match item {
                                syn::ImplItem::Fn(f) => {
                                    for input in &mut f.sig.inputs {
                                        to_self.visit_fn_arg_mut(input);
                                        if let syn::FnArg::Receiver(receiver) = input {
                                            shorten_receiver(receiver);
                                        }
                                    }
                                    to_self.visit_return_type_mut(&mut f.sig.output);
                                }
                                syn::ImplItem::Const(c) => to_self.visit_type_mut(&mut c.ty),
                                _ => {}
                            }
                        }
                    }
                }
            }
            syn::visit_mut::visit_item_impl_mut(self, imp);
        }
    }
    struct ToSelf<'w>(&'w str);
    impl VisitMut for ToSelf<'_> {
        fn visit_type_mut(&mut self, ty: &mut syn::Type) {
            if matches!(ty, syn::Type::Path(_)) && ty.to_token_stream().to_string() == self.0 {
                *ty = parse_quote! { Self };
            } else {
                syn::visit_mut::visit_type_mut(self, ty);
            }
        }
    }
    for item in items {
        Impls.visit_item_mut(item);
    }
}

/// `self: Self`, `self: &Self` and `self: &mut Self` in their short forms.
fn shorten_receiver(receiver: &mut syn::Receiver) {
    let syn::ReceiverKind::Typed(_, ty) = &receiver.kind else {
        return;
    };
    let is_self = |ty: &syn::Type| matches!(ty, syn::Type::Path(path) if path.qself.is_none() && path.path.is_ident("Self"));
    let short = match &**ty {
        ty if is_self(ty) => syn::ReceiverKind::Value,
        syn::Type::Reference(r) if r.lifetime.is_none() && is_self(&r.elem) => {
            syn::ReceiverKind::Reference(r.and_token, None, r.mutability)
        }
        _ => return,
    };
    receiver.kind = short;
}

/// Drops the names a private `use` imports which nothing else in its module
/// names, with the `#[allow(unused_imports)]` the generator put on it: the
/// imports injected into every module are needed only where that module's
/// code names them. A `pub use` re-export stays as it is, since whether it is
/// used depends on the code calling the bindings.
pub(super) fn prune_unused_imports(items: &mut Vec<Item>) {
    // Children first: a module's import can exist only to be imported again
    // by a child, through `super`, and is needed only if the child keeps it.
    for item in items.iter_mut() {
        if let Item::Mod(m) = item {
            if !is_cxx_bridge(m) {
                if let Some((_, content)) = &mut m.content {
                    prune_unused_imports(content);
                }
            }
        }
    }
    let uses = Uses::of(items);
    items.retain_mut(|item| match item {
        Item::Use(u) if is_private_allowed_use(u) => match prune_tree(&mut u.tree, &uses) {
            Kept::Nothing => false,
            Kept::Used => {
                u.attrs.retain(|attr| !is_allow_unused_imports(attr));
                true
            }
            Kept::Unsure => true,
        },
        _ => true,
    });
}

fn is_private_allowed_use(u: &syn::ItemUse) -> bool {
    matches!(u.vis, syn::Visibility::Inherited) && u.attrs.iter().any(is_allow_unused_imports)
}

fn is_allow_unused_imports(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("allow")
        && attr.meta.to_token_stream().to_string() == "allow (unused_imports)"
}

/// The names a module's code reaches through its imports: the first segment
/// of a path, anywhere a path is written - a type, an expression, a pattern,
/// a trait bound, a macro or an attribute - or of another import. Field,
/// binding, parameter and member names are not paths, so they do not count.
/// A one-segment path in an expression or pattern may name a local variable
/// rather than the import, and a macro's tokens are not parsed, so a name
/// seen only there is `unsure`: its import stays, and keeps its allow.
#[derive(Default)]
struct Uses {
    used: std::collections::HashSet<String>,
    unsure: std::collections::HashSet<String>,
}

impl Uses {
    fn of(items: &[Item]) -> Self {
        let mut uses = Self::default();
        for item in items {
            match item {
                Item::Use(u) if is_private_allowed_use(u) => {}
                Item::Mod(m) => {
                    // What a child imports from here through `super`.
                    for child in m.content.iter().flat_map(|(_, content)| content) {
                        if let Item::Use(u) = child {
                            if let syn::UseTree::Path(path) = &u.tree {
                                if path.ident == "super" {
                                    uses.use_tree_leaves(&path.tree);
                                }
                            }
                        }
                    }
                }
                Item::Use(u) => uses.use_tree_root(&u.tree),
                other => uses.visit_item_mut(&mut other.clone()),
            }
        }
        uses
    }

    fn use_tree_root(&mut self, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                self.used.insert(path.ident.to_string());
            }
            syn::UseTree::Name(name) => {
                self.used.insert(name.ident.to_string());
            }
            syn::UseTree::Rename(rename) => {
                self.used.insert(rename.ident.to_string());
            }
            syn::UseTree::Group(group) => group.items.iter().for_each(|t| self.use_tree_root(t)),
            syn::UseTree::Glob(_) => {}
        }
    }

    fn use_tree_leaves(&mut self, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => self.use_tree_leaves(&path.tree),
            syn::UseTree::Name(name) => {
                self.used.insert(name.ident.to_string());
            }
            syn::UseTree::Rename(rename) => {
                self.used.insert(rename.ident.to_string());
            }
            syn::UseTree::Group(group) => group.items.iter().for_each(|t| self.use_tree_leaves(t)),
            syn::UseTree::Glob(_) => {}
        }
    }

    fn unsure_tokens(&mut self, tokens: TokenStream) {
        for tree in tokens {
            match tree {
                proc_macro2::TokenTree::Ident(ident) => {
                    self.unsure.insert(ident.to_string());
                }
                proc_macro2::TokenTree::Group(group) => self.unsure_tokens(group.stream()),
                _ => {}
            }
        }
    }
}

impl VisitMut for Uses {
    fn visit_item_mod_mut(&mut self, _: &mut ItemMod) {}
    fn visit_item_use_mut(&mut self, u: &mut syn::ItemUse) {
        self.use_tree_root(&u.tree);
    }
    fn visit_type_path_mut(&mut self, ty: &mut syn::TypePath) {
        if ty.qself.is_none() && ty.path.leading_colon.is_none() {
            if let Some(first) = ty.path.segments.first() {
                self.used.insert(first.ident.to_string());
            }
        }
        syn::visit_mut::visit_type_path_mut(self, ty);
    }
    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        if path.leading_colon.is_none() {
            if let Some(first) = path.segments.first() {
                let name = first.ident.to_string();
                if path.segments.len() > 1 {
                    self.used.insert(name);
                } else {
                    self.unsure.insert(name);
                }
            }
        }
        syn::visit_mut::visit_path_mut(self, path);
    }
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        self.visit_path_mut(&mut mac.path);
        self.unsure_tokens(mac.tokens.clone());
    }
}

/// What is left of an import once the names nothing uses are dropped.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Kept {
    Nothing,
    /// Every name left is used.
    Used,
    /// Some name left may be unused.
    Unsure,
}

impl Kept {
    const fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Nothing, k) | (k, Self::Nothing) => k,
            (Self::Unsure, _) | (_, Self::Unsure) => Self::Unsure,
            (Self::Used, Self::Used) => Self::Used,
        }
    }
}

fn kept_name(name: &str, uses: &Uses) -> Kept {
    if uses.used.contains(name) {
        Kept::Used
    } else if uses.unsure.contains(name) {
        Kept::Unsure
    } else {
        Kept::Nothing
    }
}

/// Keeps the parts of `tree` which bind a name `uses` names, saying whether
/// all of them are surely used.
fn prune_tree(tree: &mut syn::UseTree, uses: &Uses) -> Kept {
    match tree {
        syn::UseTree::Path(path) => prune_tree(&mut path.tree, uses),
        syn::UseTree::Name(name) => kept_name(&name.ident.to_string(), uses),
        syn::UseTree::Rename(rename) => kept_name(&rename.rename.to_string(), uses),
        syn::UseTree::Glob(_) => Kept::Unsure,
        syn::UseTree::Group(group) => {
            let mut kept = Kept::Nothing;
            let items: syn::punctuated::Punctuated<syn::UseTree, syn::Token![,]> =
                std::mem::take(&mut group.items)
                    .into_iter()
                    .filter_map(|mut tree| {
                        let this = prune_tree(&mut tree, uses);
                        kept = kept.and(this);
                        (this != Kept::Nothing).then_some(tree)
                    })
                    .collect();
            group.items = items;
            kept
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        document_unsafe_fns, elide_single_lifetimes, prune_unused_imports, tidy_bitfield_unit,
        wrap_unsafe_calls_in_bindgen_fns,
    };
    use quote::ToTokens;
    use syn::{parse_quote, Item, ItemMod};

    #[test]
    fn a_call_to_an_extern_without_the_suffix_is_wrapped() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    unsafe extern "C" {
                        pub fn A_operator_equals(this: *mut A, arg1: *const A) -> *mut A;
                    }
                    impl A {
                        pub unsafe fn operator_equals_bindgen_original(&mut self, arg1: *const A) -> *mut A {
                            A_operator_equals(self, arg1)
                        }
                        pub unsafe fn get(&self) -> u32 {
                            self.v
                        }
                    }
                }
            }
        };
        wrap_unsafe_calls_in_bindgen_fns(&mut m);
        let out = m.to_token_stream().to_string();
        assert!(
            out.contains("{ unsafe { A_operator_equals (self , arg1) } }"),
            "{out}"
        );
        // No unsafe operation, so no block for `unused_unsafe` to flag.
        assert!(out.contains("{ self . v }"), "{out}");
    }

    #[test]
    fn a_field_named_as_an_extern_is_not_a_call() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                pub mod root {
                    unsafe extern "C" {
                        pub fn A_operator_equals(this: *mut A, arg1: *const A) -> *mut A;
                    }
                    impl B {
                        pub unsafe fn get(&self) -> u32 {
                            self.A_operator_equals
                        }
                    }
                }
            }
        };
        wrap_unsafe_calls_in_bindgen_fns(&mut m);
        let out = m.to_token_stream().to_string();
        assert!(out.contains("{ self . A_operator_equals }"), "{out}");
    }

    fn bridge_after_elision(bridge: ItemMod) -> String {
        let mut items = vec![Item::Mod(bridge)];
        elide_single_lifetimes(&mut items);
        items[0].to_token_stream().to_string()
    }

    fn documented(item: Item, every_call_unsafe: bool) -> String {
        let mut items = vec![item];
        document_unsafe_fns(&mut items, every_call_unsafe);
        items[0].to_token_stream().to_string()
    }

    #[test]
    fn a_masking_if_followed_by_an_if_becomes_one_assignment() {
        let mut m: ItemMod = parse_quote! {
            mod bindgen {
                impl<Storage> __BindgenBitfieldUnit<Storage> {
                    fn get(width: u8) -> u64 {
                        let mut val = 7u64;
                        if width < 64 {
                            val &= (1u64 << width) - 1;
                        }
                        if cfg!(target_endian = "big") {
                            val = val.reverse_bits();
                        }
                        if width < 64 {
                            val &= 1;
                        }
                        val
                    }
                }
            }
        };
        tidy_bitfield_unit(&mut m);
        let out = m.to_token_stream().to_string();
        assert!(
            out.contains("val &= if width < 64 { (1u64 << width) - 1 } else { ! 0 } ; if cfg !"),
            "{out}"
        );
        // Followed by no `if`: nothing for clippy to misread.
        assert!(out.contains("if width < 64 { val &= 1 ; } val"), "{out}");
    }

    #[test]
    fn a_bridge_receiver_lifetime_is_elided() {
        let out = bridge_after_elision(parse_quote! {
            #[cxx::bridge]
            mod cxxbridge {
                unsafe extern "C++" {
                    pub fn slot<'a>(self: Pin<&'a mut Bag>) -> Pin<&'a mut u32>;
                }
            }
        });
        assert!(
            out.contains("pub fn slot (self : Pin < & mut Bag >) -> Pin < & mut u32 >"),
            "{out}"
        );
        assert!(!out.contains("needless_lifetimes"), "{out}");
    }

    #[test]
    fn a_bridge_lifetime_on_another_input_is_kept_and_allowed() {
        let out = bridge_after_elision(parse_quote! {
            #[cxx::bridge]
            mod cxxbridge {
                unsafe extern "C++" {
                    pub fn first<'a>(b: &'a Bag) -> &'a u32;
                    pub fn chain<'a>(self: Pin<&'a mut Bag>, k: &CxxString) -> Pin<&'a mut Bag>;
                    pub fn pick<'a>(a: &'a Bag, b: &Bag) -> &'a u32;
                }
            }
        });
        assert!(
            out.contains(
                "# [allow (clippy :: needless_lifetimes)] pub fn first < 'a > (b : & 'a Bag) -> & 'a u32"
            ),
            "{out}"
        );
        // Says which input the result borrows, as `returns_borrow_from!` asked.
        assert!(
            out.contains(
                "# [allow (clippy :: needless_lifetimes)] pub fn chain < 'a > (self : Pin < & 'a mut Bag > , k : & CxxString)"
            ),
            "{out}"
        );
        // Not elidable at all: the lifetime says which input is borrowed.
        assert!(
            out.contains("; pub fn pick < 'a > (a : & 'a Bag , b : & Bag) -> & 'a u32"),
            "{out}"
        );
    }

    #[test]
    fn an_unsafe_fn_taking_raw_pointers_names_them_in_its_safety_section() {
        let out = documented(
            parse_quote! {
                /// Reads.
                pub unsafe fn read(this: *const u32, n: u32, out: *mut u32) {}
            },
            true,
        );
        assert!(
            out.contains(
                "# [doc = \"\\n # Safety\\n\\n Rust cannot check this function's requirements, \
                 such as the ownership and lifetime of its arguments (raw pointers `this` and \
                 `out` included); the caller must meet them.\"]"
            ),
            "{out}"
        );
    }

    #[test]
    fn an_unsafe_fn_under_the_unsafe_policy_says_so() {
        let out = documented(
            parse_quote! {
                pub mod m {
                    pub trait T {
                        unsafe fn f(&self, cb: Option<unsafe extern "C" fn(*mut u8)>);
                    }
                    impl S {
                        pub unsafe fn g(&self) {}
                        unsafe fn private(&self) {}
                    }
                }
            },
            true,
        );
        assert_eq!(out.matches("`safety!` policy").count(), 2, "{out}");
    }

    #[test]
    fn an_existing_safety_section_is_kept_as_it_is() {
        let out = documented(
            parse_quote! {
                /// # Safety
                ///
                /// Mine.
                pub unsafe fn f(p: *const u8) {}
            },
            false,
        );
        assert_eq!(out.matches("# Safety").count(), 1, "{out}");
    }

    #[test]
    fn a_bridge_declaration_gets_its_section_and_an_allow_where_exported() {
        let mut items: Vec<Item> = vec![
            parse_quote! {
                #[cxx::bridge]
                mod cxxbridge {
                    unsafe extern "C++" {
                        pub unsafe fn consume(p: *mut u32);
                        pub unsafe fn poke(self: Pin<&mut Gauge>, p: *mut u32);
                        pub unsafe fn consume_autocxx_wrapper(p: *mut u32);
                        pub fn safe(p: u32);
                    }
                }
            },
            parse_quote! { pub use cxxbridge::consume; },
        ];
        document_unsafe_fns(&mut items, false);
        let out = items[0].to_token_stream().to_string();
        assert_eq!(out.matches("raw pointer `p` included").count(), 2, "{out}");
        assert_eq!(out.matches("missing_safety_doc").count(), 2, "{out}");
        assert!(
            out.contains("; pub unsafe fn consume_autocxx_wrapper (p : * mut u32)"),
            "{out}"
        );
    }

    #[test]
    fn only_bindgen_impls_of_reexported_types_are_documented() {
        let mut items: Vec<Item> = vec![
            parse_quote! {
                mod bindgen {
                    pub mod root {
                        impl Flags {
                            pub unsafe fn a_raw(this: *const Self) -> u32 { 0 }
                            pub unsafe fn get_bindgen_original_bindgen_original(&self) -> u32 { 0 }
                        }
                        impl __BindgenBitfieldUnit<S> {
                            pub unsafe fn raw_get(this: *const Self) -> u64 { 0 }
                        }
                    }
                }
            },
            parse_quote! { pub use bindgen::root::Flags; },
        ];
        document_unsafe_fns(&mut items, false);
        let out = items[0].to_token_stream().to_string();
        assert_eq!(out.matches("# Safety").count(), 2, "{out}");
        assert!(
            out.contains("It is bindgen's binding, which autocxx does not use."),
            "{out}"
        );
        assert!(out.contains("> { pub unsafe fn raw_get"), "{out}");
    }

    fn pruned(m: ItemMod) -> String {
        let mut items = vec![Item::Mod(m)];
        prune_unused_imports(&mut items);
        items[0].to_token_stream().to_string()
    }

    #[test]
    fn a_field_named_like_an_import_does_not_use_it() {
        let out = pruned(parse_quote! {
            mod n {
                #[allow(unused_imports)]
                use self::super::super::root;
                pub struct S {
                    pub root: i32,
                }
            }
        });
        assert!(!out.contains("use self"), "{out}");
    }

    #[test]
    fn a_parameter_named_like_an_import_does_not_use_it() {
        let out = pruned(parse_quote! {
            mod n {
                #[allow(unused_imports)]
                use self::super::super::root;
                pub fn f(root: i32) -> i32 {
                    let x = Point { root };
                    x.root
                }
            }
        });
        // `Point { root }` reads a local, which a one-segment path cannot
        // tell from the import: kept, with its allow.
        assert!(out.contains("use self :: super :: super :: root"), "{out}");
        assert!(out.contains("allow (unused_imports)"), "{out}");
    }

    #[test]
    fn a_name_used_only_inside_a_macro_keeps_its_import_and_allow() {
        let out = pruned(parse_quote! {
            mod n {
                #[allow(unused_imports)]
                use self::super::super::root;
                pub fn f() {
                    assert!(root::G == 0);
                }
            }
        });
        assert!(out.contains("use self :: super :: super :: root"), "{out}");
        assert!(out.contains("allow (unused_imports)"), "{out}");
    }

    #[test]
    fn a_path_through_an_import_uses_it() {
        let out = pruned(parse_quote! {
            mod n {
                #[allow(unused_imports)]
                use self::super::super::root;
                pub type T = root::n::S;
            }
        });
        assert!(out.contains("use self :: super :: super :: root"), "{out}");
        assert!(!out.contains("allow (unused_imports)"), "{out}");
    }
}
