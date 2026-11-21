//! The static narration check of §2.2.1 Phase 5 (D38 c): before a candidate runs, its source
//! is checked for `narrate` calls that are present and "commensurate with the function's
//! control-flow complexity". The paper gives no rule; ours:
//!
//! - **Reachable functions:** `run` plus every free function of the file that `run` calls,
//!   directly or transitively, by a plain-path call (`helper(..)`). Closures belong to the
//!   function that contains them; methods and unreached functions are ignored.
//! - **Narration call sites:** calls of `arc_guest::narrate(..)`, or of bare `narrate(..)` when
//!   the file imports it from `arc_guest` (`use arc_guest::narrate` or in a
//!   `use arc_guest::{..}` list) and defines no item of its own named `narrate`. A call whose
//!   argument is an empty string literal does not count; each site counts once.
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
use syn::{Expr, ExprCall, Item, ItemFn, Lit, UseTree};

use crate::BuilderConfig;

/// Most tokens that may nest without a separator (summed over enclosing groups): `syn`
/// recurses at most once per token, so this bounds its depth whatever the bracket depth.
/// The same bound as the source gate's (`arc-host`, D30), with the same parse stack.
const MAX_RUN: usize = 1024;
const PARSE_STACK_BYTES: usize = 128 << 20;

/// What is wrong with the narration of `source`, one function's Rust file as B wrote it
/// (empty: it passes). Each problem says what was found and what is needed (D38).
pub fn check(source: &str, config: &BuilderConfig) -> Vec<String> {
    let cap = config.max_narration_source_bytes;
    if source.len() > cap {
        let len = source.len();
        return vec![format!("the source is {len} bytes, over the cap of {cap}")];
    }
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("arc-narration-check".to_owned())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, || check_here(source, config))
            .map(std::thread::ScopedJoinHandle::join)
    });
    match result {
        Ok(Ok(Ok(()))) => Vec::new(),
        Ok(Ok(Err(problem))) => vec![problem],
        // Fail closed: a check that cannot run rejects the source.
        Err(e) => vec![format!("the narration check could not start ({e})")],
        Ok(Err(_)) => vec!["the narration check failed internally (a host bug)".to_owned()],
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
    let mut counter = Counter {
        bare_narrate: imports_narrate(&file.items) && !defines_narrate(&file.items),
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

/// Whether the file defines an item of its own named `narrate`.
fn defines_narrate(items: &[Item]) -> bool {
    items.iter().any(|item| {
        let ident = match item {
            Item::Fn(i) => &i.sig.ident,
            Item::Const(i) => &i.ident,
            Item::Static(i) => &i.ident,
            Item::Struct(i) => &i.ident,
            Item::Enum(i) => &i.ident,
            Item::Mod(i) => &i.ident,
            Item::Type(i) => &i.ident,
            Item::Macro(i) => match &i.ident {
                Some(ident) => ident,
                None => return false,
            },
            _ => return false,
        };
        ident == "narrate"
    })
}

/// Counts narrate sites and decision points in the bodies it visits, and collects the free
/// functions they call by plain path.
struct Counter<'a> {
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
                [a, n] => a == "arc_guest" && n == "narrate",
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
        } else if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && let Some(name) = p.path.get_ident().map(ToString::to_string)
            && self.fns.contains_key(&name)
        {
            self.called.push(name);
        }
        visit::visit_expr_call(self, call);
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
