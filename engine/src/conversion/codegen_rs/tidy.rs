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

const fn is_one_unsafe_block(block: &Block) -> bool {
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

/// Drops a function's only lifetime parameter where Rust's elision rules
/// would give every output the same one: it is named by exactly one input,
/// which is the receiver or the sole input holding a reference, and the
/// function has no other generic parameters.
pub(super) fn elide_single_lifetimes(items: &mut [Item]) {
    struct Elide;
    impl VisitMut for Elide {
        fn visit_item_fn_mut(&mut self, f: &mut ItemFn) {
            if !f.block.to_token_stream().to_string().contains('\'') {
                elide_in_signature(&mut f.sig);
            }
            syn::visit_mut::visit_item_fn_mut(self, f);
        }
        fn visit_impl_item_fn_mut(&mut self, f: &mut ImplItemFn) {
            if !f.block.to_token_stream().to_string().contains('\'') {
                elide_in_signature(&mut f.sig);
            }
            syn::visit_mut::visit_impl_item_fn_mut(self, f);
        }
        fn visit_item_mod_mut(&mut self, m: &mut ItemMod) {
            // cxx returns a reference whose lifetime is elided through an
            // out-parameter rather than directly, so the bridge keeps its
            // explicit lifetimes.
            if !is_cxx_bridge(m) {
                syn::visit_mut::visit_item_mod_mut(self, m);
            }
        }
    }
    for item in items {
        Elide.visit_item_mut(item);
    }
}

fn elide_in_signature(sig: &mut syn::Signature) {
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

    let params: Vec<_> = sig.generics.params.iter().collect();
    let [syn::GenericParam::Lifetime(only)] = params.as_slice() else {
        return;
    };
    if sig.generics.where_clause.is_some() || !only.bounds.is_empty() {
        return;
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
        return;
    };
    // An `impl Trait` input's lifetime cannot be elided on stable Rust.
    if named.to_token_stream().to_string().contains("impl ") {
        return;
    }
    let is_receiver = match named {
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
    if !is_receiver && others_borrow {
        return;
    }
    for input in &mut sig.inputs {
        Strip(&lifetime).visit_fn_arg_mut(input);
    }
    Strip(&lifetime).visit_return_type_mut(&mut sig.output);
    sig.generics.params.clear();
    sig.generics.lt_token = None;
    sig.generics.gt_token = None;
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
    use super::prune_unused_imports;
    use quote::ToTokens;
    use syn::{parse_quote, Item, ItemMod};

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
