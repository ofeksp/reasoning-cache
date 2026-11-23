//! The pre-parse limits on model-written source and the large-stack thread `syn` parses it on,
//! shared by the D30 source gate ([`crate::SourceGate`]) and `arc-build`'s narration check
//! (D38, which ties its nesting rule to D30). Each caller supplies its limits, maps an
//! [`Exceeded`] or a [`ParseThreadError`] to its own diagnostics, and names its thread.

use proc_macro2::{Span, TokenStream, TokenTree};

/// Upper bound on the run limit whatever a caller asks for: [`on_parse_thread`]'s stack is
/// sized for it. It also bounds the group depth, since every group counts one token towards
/// the run.
pub const MAX_RUN_CEILING: usize = 1024;

/// Stack of the thread that parses. `syn` recurses once per nesting level, and its debug-build
/// frames are large (≈ 16–40 KiB per `A<A<…>>` level); [`NestingLimits::check`] bounds the
/// levels to about [`MAX_RUN_CEILING`]. A source gate test parses the worst constructs at that
/// bound; they need under 32 MiB in a debug build.
const PARSE_STACK_BYTES: usize = 128 << 20;

/// A depth and run limit for [`NestingLimits::check`]; the run is at most [`MAX_RUN_CEILING`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NestingLimits {
    max_depth: usize,
    max_run: usize,
}

/// Which pre-parse limit a token stream exceeds, at the token where it did.
#[derive(Debug, Clone, Copy)]
pub enum Exceeded {
    /// Brackets nest deeper than [`NestingLimits::max_depth`]: the group that would.
    Depth(Span),
    /// More than [`NestingLimits::max_run`] tokens nest without a separator: the first token
    /// past it.
    Run(Span),
}

impl NestingLimits {
    /// `max_depth` groups and `max_run` tokens, the run clamped to [`MAX_RUN_CEILING`].
    pub fn new(max_depth: usize, max_run: usize) -> Self {
        Self {
            max_depth,
            max_run: max_run.min(MAX_RUN_CEILING),
        }
    }

    /// The deepest group nesting allowed.
    pub fn max_depth(self) -> usize {
        self.max_depth
    }

    /// The longest run allowed (at most [`MAX_RUN_CEILING`]).
    pub fn max_run(self) -> usize {
        self.max_run
    }

    /// Iterative check of the two limits, so a hostile file cannot overflow the stack here or
    /// in `syn`, which recurses once per nesting level.
    ///
    /// Depth: groups nested deeper than `max_depth`. Run: `syn` also nests *without* brackets
    /// (`!!!!x`, `a = b = c`, `A<A<…>>`, `&&&T`, `|| || x`), at most one level per token. So for
    /// every token this adds up, over the token and all its enclosing groups, the tokens since
    /// the last separator at that level, and fails past `max_run`. `;` and `=>` always
    /// separate (`=>` only ends a match arm's pattern or guard, which `syn` has finished
    /// parsing, and the arm's body starts afresh); `,` separates only in a run without `<` or
    /// `|` (inside generics or closure parameters a comma does not end the nesting).
    pub fn check(self, stream: &TokenStream) -> Result<(), Exceeded> {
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
        let level = |tokens: &TokenStream, base| Level {
            tokens: tokens.clone().into_iter(),
            base,
            run: 0,
            nested: false,
            joint_eq: false,
        };
        let mut stack = vec![level(stream, 0)];
        while let Some(top) = stack.last_mut() {
            let Some(tt) = top.tokens.next() else {
                stack.pop();
                continue;
            };
            top.run += 1;
            let total = top.base + top.run;
            if total > self.max_run {
                return Err(Exceeded::Run(tt.span()));
            }
            let joint_eq = std::mem::take(&mut top.joint_eq);
            match &tt {
                TokenTree::Punct(p) => match p.as_char() {
                    ';' => (top.run, top.nested) = (0, false),
                    '>' if joint_eq => (top.run, top.nested) = (0, false),
                    ',' if !top.nested => top.run = 0,
                    '<' | '|' => top.nested = true,
                    '=' => top.joint_eq = p.spacing() == proc_macro2::Spacing::Joint,
                    _ => {}
                },
                TokenTree::Group(g) => {
                    // `stack.len()` is the depth the new group would have.
                    if stack.len() > self.max_depth {
                        return Err(Exceeded::Depth(g.span()));
                    }
                    stack.push(level(&g.stream(), total));
                }
                TokenTree::Ident(_) | TokenTree::Literal(_) => {}
            }
        }
        Ok(())
    }
}

/// Why [`on_parse_thread`] has no value: a host fault, not a fault of the source.
#[derive(Debug)]
pub enum ParseThreadError {
    /// The thread could not be started.
    Spawn(std::io::Error),
    /// The closure panicked (a host bug).
    Panicked,
}

/// Runs `f` on a scoped thread named `name` with the parse stack (`syn` is recursive) and
/// returns its value. **Blocks** until the thread ends; from async code call it through
/// `spawn_blocking` (D25).
pub fn on_parse_thread<T: Send>(
    name: &str,
    f: impl FnOnce() -> T + Send,
) -> Result<T, ParseThreadError> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, f)
            .map_err(ParseThreadError::Spawn)?
            .join()
            .map_err(|_| ParseThreadError::Panicked)
    })
}

#[cfg(test)]
mod tests;
