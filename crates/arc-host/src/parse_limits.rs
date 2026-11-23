//! The pre-parse limits on model-written source and the large-stack thread `syn` parses it on,
//! shared by the D30 source gate and `arc-build`'s narration check (D38 c ties its rule to
//! D30). Each caller supplies its limits, names its thread ([`ParseThread`]) and keeps its own
//! diagnostics.

use proc_macro2::{Spacing, Span, TokenStream, TokenTree};

/// Upper bound on the run limit whatever a caller asks for: [`on_parse_thread`]'s stack is
/// sized for it. It also bounds the group depth, since every group counts one token towards
/// the run.
pub const MAX_RUN_CEILING: usize = 1024;

/// Stack of the thread that parses. `syn` recurses once per nesting level, and its debug-build
/// frames are large (≈ 16–40 KiB per `A<A<…>>` level); [`check_nesting`] bounds the levels to
/// about [`MAX_RUN_CEILING`]. A source gate test parses the worst constructs at that bound;
/// they need under 32 MiB in a debug build.
const PARSE_STACK_BYTES: usize = 128 << 20;

/// Which limit of [`check_nesting`] a token stream exceeds, at the token where it did.
#[derive(Debug, Clone, Copy)]
pub enum Exceeded {
    /// Brackets nest deeper than the depth limit.
    Depth {
        /// The group that would be one level too deep.
        at: Span,
    },
    /// More tokens than the run limit nest without a separator.
    Run {
        /// The first token past the limit.
        at: Span,
        /// The run limit applied: the caller's, clamped to [`MAX_RUN_CEILING`].
        limit: usize,
    },
}

/// Iterative check of the two pre-parse limits, so a hostile file cannot overflow the stack
/// here or in `syn`, which recurses once per nesting level; `max_run` is clamped to
/// [`MAX_RUN_CEILING`].
///
/// Depth: groups nested deeper than `depth`. Run: `syn` also nests *without* brackets
/// (`!!!!x`, `a = b = c`, `A<A<…>>`, `&&&T`, `|| || x`), at most one level per token. So for
/// every token this adds up, over the token and all its enclosing groups, the tokens since the
/// last separator at that level, and fails past `max_run`. `;` and `=>` always separate (`=>`
/// only ends a match arm's pattern or guard, which `syn` has finished parsing, and the arm's
/// body starts afresh); `,` separates only in a run without `<` or `|` (inside generics or
/// closure parameters a comma does not end the nesting).
pub fn check_nesting(tokens: &TokenStream, depth: usize, max_run: usize) -> Result<(), Exceeded> {
    struct Level {
        tokens: proc_macro2::token_stream::IntoIter,
        /// Run length of the enclosing levels when this group opened.
        base: usize,
        /// Tokens since the last separator at this level.
        run: usize,
        /// Whether this run contains `<` or `|`, so a comma does not end it.
        nested: bool,
        /// Whether the previous token was a `=` joined to the next one (`=>` starts).
        joint_eq: bool,
    }
    impl Level {
        fn new(tokens: &TokenStream, base: usize) -> Self {
            Self {
                tokens: tokens.clone().into_iter(),
                base,
                run: 0,
                nested: false,
                joint_eq: false,
            }
        }
    }
    let limit = max_run.min(MAX_RUN_CEILING);
    let mut stack = vec![Level::new(tokens, 0)];
    while let Some(level) = stack.last_mut() {
        let Some(tt) = level.tokens.next() else {
            stack.pop();
            continue;
        };
        level.run += 1;
        let total = level.base + level.run;
        if total > limit {
            return Err(Exceeded::Run {
                at: tt.span(),
                limit,
            });
        }
        let joint_eq = std::mem::take(&mut level.joint_eq);
        match &tt {
            TokenTree::Punct(p) => match p.as_char() {
                ';' => {
                    level.run = 0;
                    level.nested = false;
                }
                '>' if joint_eq => {
                    level.run = 0;
                    level.nested = false;
                }
                ',' if !level.nested => level.run = 0,
                '<' | '|' => level.nested = true,
                '=' => level.joint_eq = p.spacing() == Spacing::Joint,
                _ => {}
            },
            TokenTree::Group(g) => {
                // `stack.len()` is the depth the new group would have.
                if stack.len() > depth {
                    return Err(Exceeded::Depth { at: g.span() });
                }
                stack.push(Level::new(&g.stream(), total));
            }
            TokenTree::Ident(_) | TokenTree::Literal(_) => {}
        }
    }
    Ok(())
}

/// The threads [`on_parse_thread`] runs, one per caller. A closed set: each name is fixed here,
/// so no caller can pass one that `std::thread::Builder` panics on (an interior NUL).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseThread {
    /// The D30 source gate: `arc-source-gate`.
    SourceGate,
    /// `arc-build`'s narration check (D38 c): `arc-narration-check`.
    NarrationCheck,
}

impl ParseThread {
    /// The thread's name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SourceGate => "arc-source-gate",
            Self::NarrationCheck => "arc-narration-check",
        }
    }
}

/// Why [`on_parse_thread`] has no value: a host fault, not a fault of the source.
#[derive(Debug, thiserror::Error)]
pub enum ParseThreadError {
    /// The thread could not be started.
    #[error("the parse thread could not start")]
    Spawn(#[source] std::io::Error),
    /// The closure panicked (a host bug).
    #[error("the parse thread panicked (a host bug)")]
    Panicked,
}

/// Runs `f` on a scoped thread named after `thread`, with the parse stack, and returns its
/// value. **Blocks** until the thread ends; from async code call it through `spawn_blocking`
/// (D25).
pub fn on_parse_thread<T: Send>(
    thread: ParseThread,
    f: impl FnOnce() -> T + Send,
) -> Result<T, ParseThreadError> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name(thread.name().to_owned())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, f)
            .map_err(ParseThreadError::Spawn)?
            .join()
            .map_err(|_| ParseThreadError::Panicked)
    })
}

#[cfg(test)]
mod tests;
