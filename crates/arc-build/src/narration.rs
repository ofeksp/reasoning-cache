//! The static narration check of §2.2.1 Phase 5 (D38 c): before a candidate runs, its source
//! is checked for `narrate` calls that are present and "commensurate with the function's
//! control-flow complexity". The paper gives no rule; ours:
//!
//! - **Reachable functions:** `run` plus every free function of the file that `run` refers
//!   to, directly or transitively, by path (`h(..)`, `h::<T>(..)`, `crate::h`, `self::h`, or
//!   `h` as a value such as `.map(h)`). Closures belong to the function that contains them;
//!   methods, nested items and unreached functions are ignored.
//! - **Narration call sites:** calls of `arc_guest::narrate(..)`, or of bare `narrate(..)` when
//!   the file imports it from `arc_guest` (`use arc_guest::narrate` or in a
//!   `use arc_guest::{..}` list) and binds no `narrate` of its own anywhere (item, nested item,
//!   enum variant, `let`, parameter or any other pattern, rename, any other `use` of a
//!   `narrate`, any glob import but `arc_guest`'s). If the file binds `arc_guest` itself (an
//!   item, a `use … as arc_guest`), no call counts. A call whose argument is an empty string
//!   literal does not count; each site counts once.
//! - **Decision points:** each `if` (an `else if` is its own), each `match` arm beyond the
//!   first, each `while`, `while let`, `for` and `loop`.
//! - **Pass** when sites ≥ `1 + decision_points / branches_per_narration`.
//!
//! The source is size- and nesting-checked before `syn` parses it, and parsing runs on a
//! thread with a large stack, so hostile input cannot overflow the stack.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use proc_macro2::{Spacing, TokenStream, TokenTree};
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, Ident, Item, ItemFn, Lit, UseTree};

use crate::BuilderConfig;

/// Most tokens that may nest without a separator (summed over enclosing groups): `syn`
/// recurses at most once per token, so this bounds its depth whatever the bracket depth.
/// The same bound as the source gate's (`arc-host`, D30), with the same parse stack.
const MAX_RUN: usize = 1024;
const PARSE_STACK_BYTES: usize = 128 << 20;

/// A fault of the host, not of B's source: the check could not run.
#[derive(Debug, thiserror::Error)]
pub enum NarrationError {
    /// The parsing thread could not be started.
    #[error("the narration check thread could not start")]
    Spawn(#[source] std::io::Error),
    /// The parsing thread panicked (a host bug).
    #[error("the narration check failed internally (a host bug)")]
    Internal,
}

/// What is wrong with the narration of `source`, one function's Rust file as B wrote it
/// (empty: it passes). Each problem is meant for B: it says what was found and what is
/// needed (D38). A host fault is an [`NarrationError`] instead.
///
/// **Blocks**: parsing runs on a scoped thread with a large stack that this call joins; from
/// async code call it through `spawn_blocking` (D25).
pub fn check(source: &str, config: &BuilderConfig) -> Result<Vec<String>, NarrationError> {
    let cap = config.max_narration_source_bytes;
    if source.len() > cap {
        let len = source.len();
        return Ok(vec![format!(
            "the source is {len} bytes, over the cap of {cap}"
        )]);
    }
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("arc-narration-check".to_owned())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || check_here(source, config))
            .map(std::thread::ScopedJoinHandle::join)
    });
    match result {
        Ok(Ok(Ok(()))) => Ok(Vec::new()),
        Ok(Ok(Err(problem))) => Ok(vec![problem]),
        Err(e) => Err(NarrationError::Spawn(e)),
        Ok(Err(_)) => Err(NarrationError::Internal),
    }
}

fn check_here(source: &str, config: &BuilderConfig) -> Result<(), String> {
    let parse_error =
        |line: usize, e: &dyn std::fmt::Display| format!("parse error at line {line}: {e}");
    let tokens =
        TokenStream::from_str(source).map_err(|e| parse_error(e.span().start().line, &e))?;
    nesting(&tokens, config.max_narration_source_depth)?;
    let file =
        syn::parse2::<syn::File>(tokens).map_err(|e| parse_error(e.span().start().line, &e))?;

    let fns: BTreeMap<String, &ItemFn> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some((f.sig.ident.to_string(), f)),
            _ => None,
        })
        .collect();
    if !fns.contains_key("run") {
        return Err("no `fn run` defined: the entry function must be `pub fn run()`".to_owned());
    }
    let mut bound = Bindings::default();
    bound.visit_file(&file);
    let mut counter = Counter {
        sdk: !bound.arc_guest,
        bare_narrate: !bound.arc_guest && !bound.narrate && imports_narrate(&file.items),
        fns: &fns,
        sites: 0,
        decisions: 0,
        called: Vec::new(),
    };
    let mut seen = BTreeSet::from(["run".to_owned()]);
    let mut queue = vec!["run".to_owned()];
    while let Some(name) = queue.pop() {
        if let Some(f) = fns.get(&name) {
            counter.visit_block(&f.block);
        }
        for callee in std::mem::take(&mut counter.called) {
            if seen.insert(callee.clone()) {
                queue.push(callee);
            }
        }
    }
    let (sites, decisions) = (counter.sites, counter.decisions);
    let needed = 1 + decisions / config.branches_per_narration;
    if sites == 0 {
        Err(format!(
            "no narrate call reachable from `run` ({decisions} decision points; at least \
             {needed} needed): narrate each step with `narrate(..)` from arc_guest"
        ))
    } else if sites < needed {
        Err(format!(
            "{sites} narrate call(s) for {decisions} decision points; at least {needed} needed"
        ))
    } else {
        Ok(())
    }
}

/// Rejects brackets nested deeper than `max_depth`, or more than [`MAX_RUN`] tokens nesting
/// without a `;`, a `=>`, or a `,` outside generics and closure parameters (iterative).
fn nesting(tokens: &TokenStream, max_depth: usize) -> Result<(), String> {
    // Per open group: its tokens, the run of the enclosing groups, this group's run, whether a
    // `<` or `|` makes a `,` not end the run, and whether the last token was a joint `=`.
    let mut stack = vec![(tokens.clone().into_iter(), 0, 0, false, false)];
    while let Some((iter, base, run, nested, joint_eq)) = stack.last_mut() {
        let Some(tt) = iter.next() else {
            stack.pop();
            continue;
        };
        *run += 1;
        let total = *base + *run;
        if total > MAX_RUN {
            return Err(format!(
                "more than {MAX_RUN} tokens nest without a `;`: split the expression into \
                 statements"
            ));
        }
        let after_eq = std::mem::take(joint_eq);
        match &tt {
            TokenTree::Punct(p) => match p.as_char() {
                ';' => (*run, *nested) = (0, false),
                '>' if after_eq => (*run, *nested) = (0, false),
                ',' if !*nested => *run = 0,
                '<' | '|' => *nested = true,
                '=' => *joint_eq = p.spacing() == Spacing::Joint,
                _ => {}
            },
            TokenTree::Group(g) => {
                // `stack.len()` is the depth the new group would have.
                if stack.len() > max_depth {
                    return Err(format!("brackets nest deeper than {max_depth} levels"));
                }
                stack.push((g.stream().into_iter(), total, 0, false, false));
            }
            TokenTree::Ident(_) | TokenTree::Literal(_) => {}
        }
    }
    Ok(())
}

/// Whether a `use arc_guest::narrate` or `use arc_guest::{.., narrate, ..}` is in the file.
fn imports_narrate(items: &[Item]) -> bool {
    fn names_narrate(tree: &UseTree) -> bool {
        match tree {
            UseTree::Name(n) => n.ident == "narrate",
            UseTree::Group(g) => g.items.iter().any(names_narrate),
            _ => false,
        }
    }
    items.iter().any(|item| match item {
        Item::Use(u) => matches!(&u.tree, UseTree::Path(p) if p.ident == "arc_guest"
            && names_narrate(&p.tree)),
        _ => false,
    })
}

/// Which of `narrate` and `arc_guest` the file binds itself, anywhere (conservative).
#[derive(Default)]
struct Bindings {
    narrate: bool,
    arc_guest: bool,
}

impl Bindings {
    fn bind(&mut self, ident: &Ident) {
        self.narrate |= ident == "narrate";
        self.arc_guest |= ident == "arc_guest";
    }
}

impl<'ast> Visit<'ast> for Bindings {
    fn visit_item(&mut self, item: &'ast Item) {
        match item {
            Item::Const(i) => self.bind(&i.ident),
            Item::Enum(i) => self.bind(&i.ident),
            Item::ExternCrate(i) => self.bind(i.rename.as_ref().map_or(&i.ident, |r| &r.1)),
            Item::Fn(i) => self.bind(&i.sig.ident),
            Item::Macro(i) => i.ident.iter().for_each(|id| self.bind(id)),
            Item::Mod(i) => self.bind(&i.ident),
            Item::Static(i) => self.bind(&i.ident),
            Item::Struct(i) => self.bind(&i.ident),
            Item::Trait(i) => self.bind(&i.ident),
            Item::TraitAlias(i) => self.bind(&i.ident),
            Item::Type(i) => self.bind(&i.ident),
            Item::Union(i) => self.bind(&i.ident),
            // `use arc_guest;` names the SDK crate itself.
            Item::Use(u) if matches!(&u.tree, UseTree::Name(n) if n.ident == "arc_guest") => {
                return;
            }
            _ => {}
        }
        visit::visit_item(self, item);
    }

    /// The file's top-level `use arc_guest::..` imports are the SDK's own names, not
    /// bindings; every other import is visited.
    fn visit_file(&mut self, file: &'ast syn::File) {
        for item in &file.items {
            if let Item::Use(u) = item
                && matches!(&u.tree, UseTree::Path(p) if p.ident == "arc_guest")
            {
                continue;
            }
            self.visit_item(item);
        }
    }

    /// Any other leaf import binds its name, wherever it is (a block-level
    /// `use E::narrate` shadows the file's SDK import).
    fn visit_use_name(&mut self, n: &'ast syn::UseName) {
        self.bind(&n.ident);
    }

    /// Any other glob import may bring a `narrate` into scope (conservative).
    fn visit_use_glob(&mut self, _: &'ast syn::UseGlob) {
        self.narrate = true;
    }

    fn visit_variant(&mut self, v: &'ast syn::Variant) {
        self.bind(&v.ident);
        visit::visit_variant(self, v);
    }

    fn visit_use_rename(&mut self, r: &'ast syn::UseRename) {
        self.bind(&r.rename);
    }

    fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
        self.bind(&p.ident);
        visit::visit_pat_ident(self, p);
    }
}

/// Counts narrate sites and decision points in the bodies it visits, and collects the free
/// functions they call by plain path.
struct Counter<'a> {
    /// `arc_guest::narrate` reaches the SDK (the file binds no `arc_guest` of its own).
    sdk: bool,
    bare_narrate: bool,
    fns: &'a BTreeMap<String, &'a ItemFn>,
    sites: usize,
    decisions: usize,
    called: Vec<String>,
}

impl Counter<'_> {
    fn is_narrate(&self, func: &Expr) -> bool {
        let Expr::Path(p) = func else { return false };
        let names: Vec<String> = p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        p.qself.is_none()
            && match names.as_slice() {
                [a, n] => self.sdk && a == "arc_guest" && n == "narrate",
                [n] => self.bare_narrate && n == "narrate" && p.path.leading_colon.is_none(),
                _ => false,
            }
    }
}

impl<'ast> Visit<'ast> for Counter<'_> {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if self.is_narrate(&call.func) {
            let empty = matches!(call.args.first(), Some(Expr::Lit(l))
                if matches!(&l.lit, Lit::Str(s) if s.value().is_empty()));
            if !(empty && call.args.len() == 1) {
                self.sites += 1;
            }
        }
        visit::visit_expr_call(self, call);
    }

    /// A path naming a free function of the file (`h`, `h::<T>`, `crate::h`, `self::h`), as
    /// a callee or a value, makes it reachable.
    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        let segs: Vec<&Ident> = e.path.segments.iter().map(|s| &s.ident).collect();
        let name = match segs.as_slice() {
            [h] => Some(h),
            [m, h] if *m == "crate" || *m == "self" => Some(h),
            _ => None,
        };
        if e.qself.is_none()
            && e.path.leading_colon.is_none()
            && let Some(name) = name.map(ToString::to_string)
            && self.fns.contains_key(&name)
        {
            self.called.push(name);
        }
        visit::visit_expr_path(self, e);
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.decisions += 1;
        visit::visit_expr_if(self, e);
    }

    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        self.decisions += e.arms.len().saturating_sub(1);
        visit::visit_expr_match(self, e);
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.decisions += 1;
        visit::visit_expr_while(self, e);
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        self.decisions += 1;
        visit::visit_expr_for_loop(self, e);
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        self.decisions += 1;
        visit::visit_expr_loop(self, e);
    }

    /// Items nested in a body (`fn`, `impl`, …) are not part of the function.
    fn visit_item(&mut self, _: &'ast Item) {}
}

#[cfg(test)]
mod tests;
