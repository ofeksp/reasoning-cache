//! Allow-list gate for LLM-written cache-function source (D30).
//!
//! Compiling a cache function runs `rustc` and `cargo` on the host, outside the wasm sandbox
//! (D28 only protects the *running* module). Source could read host files
//! (`include_str!`, `#[path]`), the build environment (`env!`) or run native code (`extern`,
//! `#[no_mangle]`, macro definitions) at build time, and the values would leak through the
//! module's outputs. [`SourceGate::check`] rejects all of that **before** the file reaches the
//! filesystem or cargo, in two passes that must both pass:
//!
//! 1. a **token pass** over the whole `proc_macro2` token stream, recursing into every group,
//!    so it also sees macro and attribute arguments, which `syn` leaves unparsed: forbidden
//!    identifiers anywhere, macro invocations outside the allow-list, attributes outside the
//!    allow-list, inner attributes, `unsafe`, `extern`, `macro`, `mod x;`, and `as <macro>`
//!    renames;
//! 2. an **AST pass** (`syn`, `full` + `visit`) over everything `syn` parses: inner attributes,
//!    attributes outside the allow-list, `mod x;`, `extern crate`/blocks/fns, `unsafe` blocks,
//!    fns, impls and traits, macro definitions, syntax `syn` keeps only as verbatim tokens, and
//!    `use` items that rename to a macro-allow-listed name or import a forbidden name.
//!
//! The gate works on tokens, not text: `include_str!(` inside a string literal or a comment
//! is accepted. Identifiers must be ASCII, so look-alike (confusable or NFC-normalised)
//! identifiers cannot slip past the lists. Every rejection is collected, not just the first.
//! The lists are data ([`SourceGate`]'s public fields); M4 may extend the derive and macro
//! lists only with lead and security sign-off.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use proc_macro2::{Delimiter, Ident, Spacing, Span, TokenStream, TokenTree};
use syn::visit::{self, Visit};

use crate::parse_limits::{
    Exceeded, MAX_RUN_CEILING, ParseThread, ParseThreadError, check_nesting, on_parse_thread,
};

/// One rejected construct in a generated source file (D30). Its text is meant for the builder
/// (B) to read and fix: it names the construct and why it is not allowed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceError {
    /// 1-based line of the construct.
    pub line: usize,
    /// 1-based column (in characters) of the construct.
    pub column: usize,
    /// The construct, e.g. `include_str!`, `#[path]`, `mod …;`, `HashMap`.
    pub construct: String,
    /// Why it is rejected and, where there is one, what to use instead.
    pub reason: String,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: `{}`: {}",
            self.line, self.column, self.construct, self.reason
        )
    }
}

/// The D30 source gate: allow-lists of attributes, derives and macros, and a list of
/// identifiers that fail a file wherever they appear. [`SourceGate::default`] holds the D30
/// lists. They are data, read through accessors; the only way to change them is the `with_*`
/// methods, so every widening is a greppable call (M4 may extend the derive and macro lists
/// only with lead and security sign-off). Forbidden identifiers win over every allow-list,
/// and the forbidden list can only grow.
#[derive(Debug, Clone)]
pub struct SourceGate {
    derives: BTreeSet<String>,
    attributes: BTreeSet<String>,
    macros: BTreeSet<String>,
    macro_crates: BTreeSet<String>,
    forbidden: BTreeSet<String>,
    allowed_lints: BTreeSet<String>,
    max_source_bytes: usize,
    max_depth: usize,
    max_run: usize,
}

/// A `SourceGate::with_*` extension that would make the gate unsafe (D30).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot allow {kind} `{name}`: {reason}")]
pub struct UnsafeExtension {
    /// `"derive"`, `"attribute"` or `"macro"`.
    pub kind: &'static str,
    /// The refused name (capped).
    pub name: String,
    /// Why it is refused.
    pub reason: &'static str,
}

/// The whitespace-separated words of `items`.
fn set(items: &str) -> BTreeSet<String> {
    items.split_whitespace().map(str::to_owned).collect()
}

impl SourceGate {
    /// Traits `#[derive(…)]` may name (bare identifiers only).
    pub fn derives(&self) -> &BTreeSet<String> {
        &self.derives
    }
    /// Attributes allowed besides `derive` and `doc` (whose arguments are checked); `allow`
    /// is among them, and its arguments are checked against [`Self::allowed_lints`].
    pub fn attributes(&self) -> &BTreeSet<String> {
        &self.attributes
    }
    /// Macros that may be invoked, bare or as `<macro_crate>::<name>!`.
    pub fn macros(&self) -> &BTreeSet<String> {
        &self.macros
    }
    /// Crates a path-qualified macro invocation may start with.
    pub fn macro_crates(&self) -> &BTreeSet<String> {
        &self.macro_crates
    }
    /// Identifiers that fail the file in any position (also as a variable or path segment).
    pub fn forbidden(&self) -> &BTreeSet<String> {
        &self.forbidden
    }
    /// Lints an `#[allow(..)]` may name besides any `clippy::<lint>` (D58 a). Fixed: no
    /// public method widens it.
    pub fn allowed_lints(&self) -> &BTreeSet<String> {
        &self.allowed_lints
    }
    /// Maximum source size in bytes, checked before anything else (256 KiB).
    pub fn max_source_bytes(&self) -> usize {
        self.max_source_bytes
    }
    /// Maximum bracket nesting depth of the token stream, checked before parsing (128).
    pub fn max_depth(&self) -> usize {
        self.max_depth
    }
    /// Maximum tokens that nest without a separator, summed over enclosing groups, checked
    /// before parsing (1024). Bounds `syn`'s recursion, which brackets alone do not.
    pub fn max_run(&self) -> usize {
        self.max_run
    }

    /// Refuses `name` if it is not a plain ASCII identifier or is on the forbidden list.
    fn extensible(&self, kind: &'static str, name: &str) -> Result<(), UnsafeExtension> {
        let refuse = |reason: &'static str| {
            Err(UnsafeExtension {
                kind,
                name: crate::error::cap_name(name),
                reason,
            })
        };
        let ident = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !ident {
            return refuse("not a plain ASCII identifier");
        }
        if self.forbidden.contains(name) {
            return refuse("it is on the forbidden list");
        }
        Ok(())
    }

    /// Allows `#[derive(name)]` (sign-off required, D30). Refuses forbidden names.
    pub fn with_derive(mut self, name: &str) -> Result<Self, UnsafeExtension> {
        self.extensible("derive", name)?;
        self.derives.insert(name.to_owned());
        Ok(self)
    }
    /// Allows the attribute `#[name…]` with any arguments (sign-off required, D30). Refuses
    /// forbidden names and attributes that are never safe: `cfg_attr` (smuggles any other
    /// attribute), `path`, `link*`, `no_mangle`, `export_name`, `unsafe`, `used`, `naked`,
    /// `doc` and `derive` (whose arguments the gate checks itself), and `cfg`; and the lint
    /// levels `expect`, `warn`, `deny` and `forbid`, which could re-enable a lint the
    /// `allow` allowlist keeps out (D58 a).
    pub fn with_attribute(mut self, name: &str) -> Result<Self, UnsafeExtension> {
        self.extensible("attribute", name)?;
        if matches!(name, "expect" | "warn" | "deny" | "forbid") {
            return Err(UnsafeExtension {
                kind: "attribute",
                name: name.to_owned(),
                reason: "lint levels other than `allow` are never allowed: they could allow \
                         `long_running_const_eval` (D58 a)",
            });
        }
        let never = matches!(
            name,
            "cfg_attr"
                | "cfg"
                | "path"
                | "no_mangle"
                | "export_name"
                | "unsafe"
                | "used"
                | "naked"
                | "doc"
                | "derive"
                | "proc_macro"
                | "proc_macro_attribute"
                | "proc_macro_derive"
        ) || name.starts_with("link");
        if never {
            return Err(UnsafeExtension {
                kind: "attribute",
                name: name.to_owned(),
                reason: "this attribute can read host files, export or link native code, or \
                         hide other attributes",
            });
        }
        self.attributes.insert(name.to_owned());
        Ok(self)
    }
    /// Allows the macro `name!` (sign-off required, D30). Refuses forbidden names and
    /// `macro_rules`.
    pub fn with_macro(mut self, name: &str) -> Result<Self, UnsafeExtension> {
        self.extensible("macro", name)?;
        if name == "macro_rules" {
            return Err(UnsafeExtension {
                kind: "macro",
                name: name.to_owned(),
                reason: "macro definitions are never allowed",
            });
        }
        self.macros.insert(name.to_owned());
        Ok(self)
    }
    /// Lets `#[allow(lint)]` name `lint` (tests only, M4/16 A4: the CPU-limit test needs a
    /// spinning compiler; no production API widens the lint allowlist, D58 a).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_lint_allowed_for_tests(mut self, lint: &str) -> Self {
        self.allowed_lints.insert(lint.to_owned());
        self
    }
    /// Forbids one more identifier everywhere.
    #[must_use]
    pub fn with_forbidden(mut self, name: &str) -> Self {
        self.forbidden.insert(name.to_owned());
        self
    }
    /// Lowers the size and nesting limits; values above the defaults are ignored.
    #[must_use]
    pub fn with_lower_limits(mut self, source_bytes: usize, depth: usize, run: usize) -> Self {
        self.max_source_bytes = self.max_source_bytes.min(source_bytes);
        self.max_depth = self.max_depth.min(depth);
        self.max_run = self.max_run.min(run);
        self
    }
}

impl Default for SourceGate {
    fn default() -> Self {
        Self {
            derives: set("Debug Clone Copy PartialEq Eq PartialOrd Ord Hash Default \
                          Serialize Deserialize"),
            attributes: set("allow inline must_use"),
            macros: set(
                "format vec write writeln matches assert assert_eq assert_ne \
                         debug_assert debug_assert_eq debug_assert_ne panic unreachable todo \
                         json concat stringify",
            ),
            macro_crates: set("std core alloc serde_json"),
            forbidden: set(
                "include include_str include_bytes env option_env concat_idents \
                            file module_path line column asm global_asm \
                            HashMap HashSet RandomState",
            ),
            allowed_lints: set(ALLOWED_LINTS),
            max_source_bytes: 256 * 1024,
            max_depth: 128,
            max_run: MAX_RUN_CEILING,
        }
    }
}

/// The lints `#[allow(..)]` may name (D58 a): only lints that cannot change what rustc does
/// with the code, never `long_running_const_eval`, whose deny-by-default stop is what ends a
/// looping `const` evaluation. Keeping it in force bounds each const evaluation; the total
/// compile time of a file is bounded by the build's CPU limit and timeout (D29, D40), not by
/// the gate.
const ALLOWED_LINTS: &str = "dead_code unused unused_variables unused_mut unused_imports \
                             unused_assignments unused_parens unused_braces unreachable_code \
                             unreachable_patterns non_snake_case non_camel_case_types \
                             non_upper_case_globals";

/// Why a forbidden identifier is rejected (D28, D30).
fn forbidden_reason(name: &str) -> String {
    let why = match name {
        "HashMap" | "HashSet" | "RandomState" => {
            "`HashMap`/`HashSet` need `wasi:random`, which the sandbox denies (D28): use \
             `BTreeMap`/`BTreeSet`"
        }
        "include" | "include_str" | "include_bytes" => {
            "reads a file of the build machine at compile time; get data through `load` instead"
        }
        "env" | "option_env" => "reads the build machine's environment at compile time",
        "file" | "line" | "column" | "module_path" => {
            "embeds build-machine paths or positions; the name is reserved everywhere, so \
             rename a variable that uses it"
        }
        "asm" | "global_asm" => "inline assembly is not allowed",
        "concat_idents" => "builds identifiers the gate cannot see",
        _ => "this identifier is not allowed",
    };
    format!("{why} (D30)")
}

impl SourceGate {
    /// Checks one generated source file (D30). Returns every rejected construct, sorted by
    /// position, or `Ok(())` if both passes accept the file.
    ///
    /// Size is checked first; the bracket depth is checked on the token stream before `syn`
    /// parses. Parsing runs on a thread with a large stack (`syn` is recursive); if that thread
    /// cannot be started the file is rejected (fail closed).
    pub fn check(&self, source: &str) -> Result<(), Vec<SourceError>> {
        if source.len() > self.max_source_bytes {
            return Err(vec![SourceError {
                line: 1,
                column: 1,
                construct: "source size".to_owned(),
                reason: format!(
                    "the file is {} bytes; the limit is {} (D30)",
                    source.len(),
                    self.max_source_bytes
                ),
            }]);
        }
        let result = on_parse_thread(ParseThread::SourceGate, || {
            self.check_on_this_thread(source)
        });
        let internal = |reason: String| {
            vec![SourceError {
                line: 1,
                column: 1,
                construct: "source gate".to_owned(),
                reason,
            }]
        };
        let mut errors = match result {
            Ok(errors) => errors,
            Err(ParseThreadError::Spawn(e)) => internal(format!(
                "the gate thread could not start ({e}); the file is rejected"
            )),
            Err(ParseThreadError::Panicked) => {
                internal("the gate failed internally (a host bug); the file is rejected".to_owned())
            }
        };
        errors.sort();
        errors
            .dedup_by(|a, b| (a.line, a.column, &a.construct) == (b.line, b.column, &b.construct));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn check_on_this_thread(&self, source: &str) -> Vec<SourceError> {
        let mut out = Errors(Vec::new());
        let tokens = match TokenStream::from_str(source) {
            Ok(tokens) => tokens,
            Err(e) => {
                out.push(e.span(), "syntax error", format!("{e}"));
                return out.0;
            }
        };
        match check_nesting(&tokens, self.max_depth, self.max_run) {
            Ok(()) => {}
            Err(Exceeded::Depth { at: span }) => {
                let reason = format!("brackets nest deeper than {} levels (D30)", self.max_depth);
                out.push(span, "nesting depth", reason);
                return out.0;
            }
            Err(Exceeded::Run {
                at: span,
                limit: max_run,
            }) => {
                let reason = format!(
                    "more than {max_run} tokens nest without a `;`, a `=>` (or a `,` outside \
                     generics and closure parameters); split the expression into statements (D30)"
                );
                out.push(span, "expression nesting", reason);
                return out.0;
            }
        }
        self.token_pass(tokens.clone(), &mut out);
        self.ast_pass(tokens, &mut out);
        out.0
    }

    /// Parses `tokens` with `syn` and runs the AST pass (the limits are already checked).
    fn ast_pass(&self, tokens: TokenStream, out: &mut Errors) {
        match syn::parse2::<syn::File>(tokens) {
            Ok(file) => AstPass { gate: self, out }.visit_file(&file),
            Err(e) => out.push(e.span(), "syntax error", e.to_string()),
        }
    }

    /// Only the token pass, on this thread (tests: each pass must hold on its own).
    #[cfg(test)]
    pub(crate) fn token_pass_only(&self, source: &str) -> Vec<SourceError> {
        let mut out = Errors(Vec::new());
        if let Ok(tokens) = TokenStream::from_str(source) {
            self.token_pass(tokens, &mut out);
        }
        out.0
    }

    /// Only the AST pass, on this thread (tests: each pass must hold on its own).
    #[cfg(test)]
    pub(crate) fn ast_pass_only(&self, source: &str) -> Vec<SourceError> {
        let mut out = Errors(Vec::new());
        if let Ok(tokens) = TokenStream::from_str(source) {
            self.ast_pass(tokens, &mut out);
        }
        out.0
    }

    // ---- token pass -------------------------------------------------------------------

    /// Checks every token of `stream`, recursing into groups (the depth is already bounded).
    fn token_pass(&self, stream: TokenStream, out: &mut Errors) {
        let tts: Vec<TokenTree> = stream.into_iter().collect();
        for (i, tt) in tts.iter().enumerate() {
            match tt {
                TokenTree::Group(g) => self.token_pass(g.stream(), out),
                TokenTree::Ident(id) => self.ident_token(&tts, i, id, out),
                TokenTree::Punct(p) if p.as_char() == '#' => self.attr_token(&tts, i, out),
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }

    fn ident_token(&self, tts: &[TokenTree], i: usize, id: &Ident, out: &mut Errors) {
        let (name, raw) = ident_name(id);
        let span = id.span();
        if !name.is_ascii() {
            out.push(
                span,
                "non-ASCII identifier",
                "identifiers must be ASCII, so look-alike characters cannot evade the gate's \
                 lists (D30); non-ASCII text belongs in string literals"
                    .to_owned(),
            );
            return;
        }
        let is_macro = is_macro_call(tts, i) && (raw || !is_keyword(&name));
        if self.forbidden.contains(&name) {
            let construct = if is_macro {
                format!("{name}!")
            } else {
                name.clone()
            };
            out.push(span, &construct, forbidden_reason(&name));
            return;
        }
        if !raw && let Some(construct) = keyword_construct(&name, tts, i) {
            out.push(span, &construct, keyword_reason(&name));
            return;
        }
        if !raw && name == "as" {
            if let Some(TokenTree::Ident(next)) = tts.get(i + 1) {
                let (target, _) = ident_name(next);
                if self.macros.contains(&target) {
                    out.push(
                        span,
                        &format!("as {target}"),
                        format!(
                            "renaming something to the allow-listed macro name `{target}` \
                             could smuggle another macro in (D30)"
                        ),
                    );
                }
            }
            return;
        }
        if is_macro {
            self.macro_call(tts, i, &name, span, out);
        }
    }

    fn macro_call(&self, tts: &[TokenTree], i: usize, name: &str, span: Span, out: &mut Errors) {
        if name == "macro_rules" {
            out.push(
                span,
                "macro_rules!",
                "macro definitions are not allowed (D30)".to_owned(),
            );
            return;
        }
        if !self.macros.contains(name) {
            out.push(
                span,
                &format!("{name}!"),
                format!(
                    "only these macros are allowed: {} (D30)",
                    self.macros.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            );
            return;
        }
        let path = macro_path(tts, i);
        let qualified_ok = match path.as_slice() {
            [] => true,
            [krate] => self.macro_crates.contains(krate.trim_start_matches("::")),
            _ => false,
        };
        if !qualified_ok {
            out.push(
                span,
                &format!("{}::{name}!", path.join("::")),
                format!(
                    "a path-qualified macro must be one of {} followed by `::` and an \
                     allow-listed name (D30)",
                    self.macro_crates
                        .iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
    }

    /// `#` at `tts[i]`: an inner attribute (`#![…]`) or an outer one (`#[…]`).
    fn attr_token(&self, tts: &[TokenTree], i: usize, out: &mut Errors) {
        let span = tts[i].span();
        match (tts.get(i + 1), tts.get(i + 2)) {
            (Some(TokenTree::Punct(bang)), Some(TokenTree::Group(g)))
                if bang.as_char() == '!' && g.delimiter() == Delimiter::Bracket =>
            {
                let name = g
                    .stream()
                    .into_iter()
                    .next()
                    .map_or_else(String::new, |t| t.to_string());
                out.push(span, &format!("#![{name}]"), INNER_ATTR_REASON.to_owned());
            }
            (Some(TokenTree::Group(g)), _) if g.delimiter() == Delimiter::Bracket => {
                for (construct, reason) in self.attr_contents(g.stream()) {
                    out.push(span, &construct, reason);
                }
            }
            _ => {}
        }
    }

    /// Checks the tokens inside `#[…]`; returns `(construct, reason)` per problem.
    fn attr_contents(&self, stream: TokenStream) -> Vec<(String, String)> {
        let tts: Vec<TokenTree> = stream.into_iter().collect();
        let Some(TokenTree::Ident(first)) = tts.first() else {
            return vec![("#[…]".to_owned(), attr_reason(self))];
        };
        let (name, _) = ident_name(first);
        if matches!(tts.get(1), Some(TokenTree::Punct(p)) if p.as_char() == ':') {
            let text: String = tts.iter().map(ToString::to_string).collect();
            let path = text.split(['(', '=']).next().unwrap_or_default().trim();
            return vec![(format!("#[{path}]"), attr_reason(self))];
        }
        match name.as_str() {
            "derive" => match (tts.get(1), tts.len()) {
                (Some(TokenTree::Group(g)), 2) if g.delimiter() == Delimiter::Parenthesis => {
                    self.derive_items(g.stream())
                }
                _ => vec![("#[derive]".to_owned(), self.derive_reason())],
            },
            "allow" => match (tts.get(1), tts.len()) {
                (Some(TokenTree::Group(g)), 2) if g.delimiter() == Delimiter::Parenthesis => {
                    self.allow_items(g.stream()).into_iter().collect()
                }
                _ => {
                    let form = match tts.get(1..).unwrap_or_default() {
                        [] => AllowForm::Bare,
                        [TokenTree::Punct(eq), TokenTree::Literal(lit)] if eq.as_char() == '=' => {
                            AllowForm::Value(Some(lit.to_string()))
                        }
                        [TokenTree::Punct(eq), ..] if eq.as_char() == '=' => AllowForm::Value(None),
                        [TokenTree::Group(g)] => AllowForm::Group(g.to_string()),
                        _ => AllowForm::Other,
                    };
                    vec![(form.construct(), self.allow_reason())]
                }
            },
            "doc" => {
                let literal = match tts.as_slice() {
                    [_, TokenTree::Punct(eq), TokenTree::Literal(lit)] if eq.as_char() == '=' => {
                        is_str_literal(&lit.to_string())
                    }
                    _ => false,
                };
                if literal {
                    Vec::new()
                } else {
                    vec![("#[doc]".to_owned(), DOC_REASON.to_owned())]
                }
            }
            _ if self.attributes.contains(&name) => Vec::new(),
            _ => vec![(format!("#[{name}]"), attr_reason(self))],
        }
    }

    fn derive_items(&self, stream: TokenStream) -> Vec<(String, String)> {
        let mut problems = Vec::new();
        let mut item: Vec<TokenTree> = Vec::new();
        let mut finish = |item: &mut Vec<TokenTree>| {
            let ok = match item.as_slice() {
                [TokenTree::Ident(id)] => {
                    let (name, _) = ident_name(id);
                    self.derives.contains(&name)
                }
                [] => true,
                _ => false,
            };
            if !ok {
                let text: String = item.iter().map(ToString::to_string).collect();
                problems.push((format!("#[derive({text})]"), self.derive_reason()));
            }
            item.clear();
        };
        for tt in stream {
            match &tt {
                TokenTree::Punct(p) if p.as_char() == ',' => finish(&mut item),
                _ => item.push(tt),
            }
        }
        finish(&mut item);
        problems
    }

    /// Checks the arguments of `#[allow(..)]` (D58 a): each must be an allowlisted lint or a
    /// two-segment `clippy::<lint>` path, all plain (not raw) identifiers; one trailing comma
    /// is accepted, an empty list or item is not. Shared by both passes, so they agree. Returns
    /// the first refused argument only: one diagnostic per attribute, however long the list.
    fn allow_items(&self, stream: TokenStream) -> Option<(String, String)> {
        let mut items: Vec<Vec<TokenTree>> = vec![Vec::new()];
        for tt in stream {
            match (&tt, items.last_mut()) {
                (TokenTree::Punct(p), _) if p.as_char() == ',' => items.push(Vec::new()),
                (_, Some(item)) => item.push(tt),
                (_, None) => {}
            }
        }
        if items.len() > 1 && items.last().is_some_and(Vec::is_empty) {
            items.pop();
        }
        let plain = |id: &Ident| !ident_name(id).1;
        let colon = |p: &proc_macro2::Punct| p.as_char() == ':';
        // A lint name, never a keyword (strict or reserved) or `_` (`clippy::fn` is not a
        // lint path).
        let lint_name = |id: &Ident| {
            let name = id.to_string();
            plain(id) && name != "_" && !is_keyword(&name) && !is_reserved_keyword(&name)
        };
        for item in &items {
            let ok = match item.as_slice() {
                [TokenTree::Ident(lint)] => {
                    plain(lint) && self.allowed_lints.contains(&lint.to_string())
                }
                [
                    TokenTree::Ident(tool),
                    TokenTree::Punct(a),
                    TokenTree::Punct(b),
                    TokenTree::Ident(lint),
                ] => {
                    plain(tool)
                        && *tool == "clippy"
                        && colon(a)
                        && a.spacing() == Spacing::Joint
                        && colon(b)
                        && lint_name(lint)
                }
                _ => false,
            };
            if !ok {
                let text: String = item.iter().map(ToString::to_string).collect();
                let construct = format!("#[allow({})]", escape_controls(&text));
                return Some((construct, self.allow_reason()));
            }
        }
        None
    }

    fn allow_reason(&self) -> String {
        format!(
            "`allow` may name only these lints, as plain names: {}, or `clippy::<lint>`; \
             other lints (such as `long_running_const_eval`), `reason = …` and other lint \
             levels are not allowed (D58 a)",
            self.allowed_lints
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn derive_reason(&self) -> String {
        format!(
            "`derive` may name only these traits, as bare names: {} (D30)",
            self.derives.iter().cloned().collect::<Vec<_>>().join(", ")
        )
    }
}

/// The shape of an `allow` attribute that is not `allow(..)`, for its refusal (D58 a).
enum AllowForm {
    /// `#[allow]`.
    Bare,
    /// `#[allow = value]`: the literal's text, or `None` for anything else.
    Value(Option<String>),
    /// `#[allow[..]]` or `#[allow{..}]`: the group's text.
    Group(String),
    /// Anything else.
    Other,
}

impl AllowForm {
    /// The construct named in the refusal, with the value escaped.
    fn construct(&self) -> String {
        match self {
            Self::Bare => "#[allow]".to_owned(),
            Self::Value(Some(value)) => format!("#[allow = {}]", escape_controls(value)),
            Self::Value(None) => "#[allow = …]".to_owned(),
            Self::Group(group) => format!("#[allow{}]", escape_controls(group)),
            Self::Other => "#[allow …]".to_owned(),
        }
    }
}

/// The token text of `expr` if it is a plain literal (not `true`/`false`, which are
/// identifiers to the token pass), so both passes name the same value.
fn lit_text(expr: &syn::Expr) -> Option<String> {
    let syn::Expr::Lit(syn::ExprLit { lit, attrs }) = expr else {
        return None;
    };
    if !attrs.is_empty() {
        return None;
    }
    let token = match lit {
        syn::Lit::Str(l) => l.token(),
        syn::Lit::ByteStr(l) => l.token(),
        syn::Lit::CStr(l) => l.token(),
        syn::Lit::Byte(l) => l.token(),
        syn::Lit::Char(l) => l.token(),
        syn::Lit::Int(l) => l.token(),
        syn::Lit::Float(l) => l.token(),
        syn::Lit::Verbatim(l) => l.clone(),
        _ => return None,
    };
    Some(token.to_string())
}

/// `text` with control characters in `\u{..}` notation.
fn escape_controls(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

const INNER_ATTR_REASON: &str =
    "inner attributes (`#![…]`, including `//!` doc comments) are not allowed; use `//` (D30)";
const DOC_REASON: &str =
    "only `#[doc = \"text\"]` with a string literal (or a `///` comment) is allowed (D30)";

fn attr_reason(gate: &SourceGate) -> String {
    format!(
        "only these attributes are allowed: derive, doc = \"…\", {} (D30)",
        gate.attributes
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `id` without a raw `r#` prefix, and whether it had one.
fn ident_name(id: &Ident) -> (String, bool) {
    let text = id.to_string();
    match text.strip_prefix("r#") {
        Some(name) => (name.to_owned(), true),
        None => (text, false),
    }
}

/// A plain (`"…"`) or raw (`r"…"`, `r#"…"#`) string literal; not a byte or C string.
fn is_str_literal(lit: &str) -> bool {
    lit.starts_with('"') || lit.starts_with("r\"") || lit.starts_with("r#")
}

/// Whether `tts[i]` is followed by `!` that starts a macro invocation (not `!=`).
fn is_macro_call(tts: &[TokenTree], i: usize) -> bool {
    match tts.get(i + 1) {
        Some(TokenTree::Punct(p)) if p.as_char() == '!' => {
            !(p.spacing() == Spacing::Joint
                && matches!(tts.get(i + 2), Some(TokenTree::Punct(q)) if q.as_char() == '='))
        }
        _ => false,
    }
}

/// The path segments before the macro name at `tts[i]`: `std::format!` → `["std"]`,
/// `::std::format!` → `["::std"]`, `format!` → `[]`.
fn macro_path(tts: &[TokenTree], i: usize) -> Vec<String> {
    let colon = |j: usize| matches!(tts.get(j), Some(TokenTree::Punct(p)) if p.as_char() == ':');
    let mut segments = Vec::new();
    let mut j = i;
    while j >= 2 && colon(j - 1) && colon(j - 2) {
        if let Some(TokenTree::Ident(id)) = j.checked_sub(3).and_then(|k| tts.get(k)) {
            segments.push(ident_name(id).0);
            j -= 3;
        } else {
            // A leading `::` (or something that is not a path); attach it to the segment.
            match segments.last_mut() {
                Some(last) => last.insert_str(0, "::"),
                None => segments.push("::".to_owned()),
            }
            break;
        }
    }
    segments.reverse();
    segments
}

/// Reserved Rust keywords (not yet used by the language; `macro`, `gen` and `yield` are in
/// [`is_keyword`]): never a lint name.
fn is_reserved_keyword(name: &str) -> bool {
    const RESERVED: &str = "abstract become box do final override priv try typeof unsized virtual";
    RESERVED.split_whitespace().any(|k| k == name)
}

/// Rust keywords: they are never macro names (a raw `r#kw!` is treated as a macro).
fn is_keyword(name: &str) -> bool {
    const KEYWORDS: &str = "as async await break const continue crate dyn else enum extern \
                            false fn for gen if impl in let loop macro match mod move mut pub \
                            ref return self Self static struct super trait true type unsafe use \
                            where while yield";
    KEYWORDS.split_whitespace().any(|k| k == name)
}

/// The construct a rejected keyword at `tts[i]` starts, if `name` is one the gate rejects.
fn keyword_construct(name: &str, tts: &[TokenTree], i: usize) -> Option<String> {
    let ident_at = |j: usize| match tts.get(j) {
        Some(TokenTree::Ident(id)) => Some(id.to_string()),
        _ => None,
    };
    let brace_at = |j: usize| matches!(tts.get(j), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace);
    let construct = match name {
        "unsafe" => match ident_at(i + 1).as_deref() {
            _ if brace_at(i + 1) => "unsafe block",
            Some("fn") => "unsafe fn",
            Some("impl") => "unsafe impl",
            Some("trait") => "unsafe trait",
            Some("extern") => "unsafe extern",
            _ => "unsafe",
        },
        "extern" => {
            // `extern crate`, `extern {…}`, `extern fn`, or the same after an ABI literal.
            let after_abi = if matches!(tts.get(i + 1), Some(TokenTree::Literal(_))) {
                i + 2
            } else {
                i + 1
            };
            match ident_at(after_abi).as_deref() {
                Some("crate") => "extern crate",
                Some("fn") => "extern fn",
                _ if brace_at(after_abi) => "extern block",
                _ => "extern",
            }
        }
        "macro" => "macro",
        "mod" => {
            let semi = matches!(tts.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == ';');
            if ident_at(i + 1).is_some() && semi {
                "mod …;"
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(construct.to_owned())
}

fn keyword_reason(name: &str) -> String {
    match name {
        "unsafe" => "`unsafe` is not allowed (D30)".to_owned(),
        "extern" => {
            "`extern` crates, blocks and functions link or declare native code (D30)".to_owned()
        }
        "macro" => "macro definitions are not allowed (D30)".to_owned(),
        _ => "an out-of-line module (`mod x;`) loads another file of the build machine; write \
              `mod x { … }` inline (D30)"
            .to_owned(),
    }
}

/// Collected errors with positions taken from spans.
struct Errors(Vec<SourceError>);

impl Errors {
    fn push(&mut self, span: Span, construct: &str, reason: String) {
        let start = span.start();
        self.0.push(SourceError {
            line: start.line.max(1),
            column: start.column + 1,
            construct: crate::error::cap_name(construct),
            reason,
        });
    }
}

// ---- AST pass ---------------------------------------------------------------------------

struct AstPass<'a> {
    gate: &'a SourceGate,
    out: &'a mut Errors,
}

fn path_text(path: &syn::Path) -> String {
    let segments: Vec<String> = path
        .segments
        .iter()
        .map(|s| ident_name(&s.ident).0)
        .collect();
    let lead = if path.leading_colon.is_some() {
        "::"
    } else {
        ""
    };
    format!("{lead}{}", segments.join("::"))
}

impl AstPass<'_> {
    fn unsafe_kw(&mut self, token: Option<&syn::Token![unsafe]>, construct: &str) {
        if let Some(t) = token {
            self.out.push(t.span, construct, keyword_reason("unsafe"));
        }
    }

    fn outer_attribute(&mut self, attr: &syn::Attribute) {
        let span = attr.pound_token.spans[0];
        let path = attr.path();
        let Some(id) = path.get_ident() else {
            let construct = format!("#[{}]", path_text(path));
            self.out.push(span, &construct, attr_reason(self.gate));
            return;
        };
        let name = ident_name(id).0;
        match name.as_str() {
            "derive" => self.derive(attr, span),
            "allow" => {
                let problems = match &attr.meta {
                    syn::Meta::List(list)
                        if matches!(list.delimiter, syn::MacroDelimiter::Paren(_)) =>
                    {
                        self.gate
                            .allow_items(list.tokens.clone())
                            .into_iter()
                            .collect()
                    }
                    meta => {
                        let form = match meta {
                            syn::Meta::Path(_) => AllowForm::Bare,
                            syn::Meta::NameValue(nv) => AllowForm::Value(lit_text(&nv.value)),
                            syn::Meta::List(list) => {
                                let delimiter = match list.delimiter {
                                    syn::MacroDelimiter::Paren(_) => Delimiter::Parenthesis,
                                    syn::MacroDelimiter::Brace(_) => Delimiter::Brace,
                                    syn::MacroDelimiter::Bracket(_) => Delimiter::Bracket,
                                };
                                let group = proc_macro2::Group::new(delimiter, list.tokens.clone());
                                AllowForm::Group(group.to_string())
                            }
                        };
                        vec![(form.construct(), self.gate.allow_reason())]
                    }
                };
                for (construct, reason) in problems {
                    self.out.push(span, &construct, reason);
                }
            }
            "doc" => {
                let literal = matches!(
                    &attr.meta,
                    syn::Meta::NameValue(nv) if matches!(
                        &nv.value,
                        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(_), attrs }) if attrs.is_empty()
                    )
                );
                if !literal {
                    self.out.push(span, "#[doc]", DOC_REASON.to_owned());
                }
            }
            _ if self.gate.attributes.contains(&name) => {}
            _ => self
                .out
                .push(span, &format!("#[{name}]"), attr_reason(self.gate)),
        }
    }

    fn derive(&mut self, attr: &syn::Attribute, span: Span) {
        let syn::Meta::List(list) = &attr.meta else {
            self.out.push(span, "#[derive]", self.gate.derive_reason());
            return;
        };
        let parsed = list.parse_args_with(
            syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
        );
        let Ok(paths) = parsed else {
            self.out.push(span, "#[derive]", self.gate.derive_reason());
            return;
        };
        for path in &paths {
            let ok = path
                .get_ident()
                .is_some_and(|id| self.gate.derives.contains(&ident_name(id).0));
            if !ok {
                let construct = format!("#[derive({})]", path_text(path));
                self.out.push(span, &construct, self.gate.derive_reason());
            }
        }
    }

    /// Checks one `use` tree; `root` is the first path segment (the crate), if known.
    fn use_tree(&mut self, tree: &syn::UseTree, root: Option<&str>) {
        match tree {
            syn::UseTree::Path(p) => {
                let name = ident_name(&p.ident).0;
                self.forbidden_ident(&p.ident);
                self.use_tree(&p.tree, Some(root.unwrap_or(&name)));
            }
            syn::UseTree::Name(n) => {
                self.forbidden_ident(&n.ident);
                let name = ident_name(&n.ident).0;
                let from_allowed = root.is_some_and(|r| self.gate.macro_crates.contains(r));
                if self.gate.macros.contains(&name) && !from_allowed {
                    self.out.push(
                        n.ident.span(),
                        &format!("use … {name}"),
                        format!(
                            "a name like the allow-listed macro `{name}` may only be imported \
                             from std, core, alloc or serde_json (D30)"
                        ),
                    );
                }
            }
            syn::UseTree::Rename(r) => {
                self.forbidden_ident(&r.ident);
                self.forbidden_ident(&r.rename);
                let target = ident_name(&r.rename).0;
                if self.gate.macros.contains(&target) {
                    self.out.push(
                        r.as_token.span,
                        &format!("as {target}"),
                        format!(
                            "renaming something to the allow-listed macro name `{target}` \
                             could smuggle another macro in (D30)"
                        ),
                    );
                }
            }
            syn::UseTree::Glob(_) => {}
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.use_tree(item, root);
                }
            }
        }
    }

    fn forbidden_ident(&mut self, id: &Ident) {
        let name = ident_name(id).0;
        if self.gate.forbidden.contains(&name) {
            self.out.push(id.span(), &name, forbidden_reason(&name));
        }
    }

    fn verbatim(&mut self, tokens: &TokenStream) {
        let span = tokens
            .clone()
            .into_iter()
            .next()
            .map_or_else(Span::call_site, |t| t.span());
        self.out.push(
            span,
            "unsupported syntax",
            "syntax the parser does not model (e.g. `macro` definitions) is not allowed (D30)"
                .to_owned(),
        );
    }
}

impl<'ast> Visit<'ast> for AstPass<'_> {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        match attr.style {
            syn::AttrStyle::Inner(_) => {
                let name = attr
                    .path()
                    .segments
                    .first()
                    .map_or_else(String::new, |s| ident_name(&s.ident).0);
                self.out.push(
                    attr.pound_token.spans[0],
                    &format!("#![{name}]"),
                    INNER_ATTR_REASON.to_owned(),
                );
            }
            syn::AttrStyle::Outer => self.outer_attribute(attr),
        }
        visit::visit_attribute(self, attr);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        if let syn::Item::Verbatim(tokens) = item {
            self.verbatim(tokens);
        }
        visit::visit_item(self, item);
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if let syn::Expr::Verbatim(tokens) = expr {
            self.verbatim(tokens);
        }
        visit::visit_expr(self, expr);
    }

    fn visit_type(&mut self, ty: &'ast syn::Type) {
        if let syn::Type::Verbatim(tokens) = ty {
            self.verbatim(tokens);
        }
        visit::visit_type(self, ty);
    }

    fn visit_pat(&mut self, pat: &'ast syn::Pat) {
        if let syn::Pat::Verbatim(tokens) = pat {
            self.verbatim(tokens);
        }
        visit::visit_pat(self, pat);
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        if let syn::ImplItem::Verbatim(tokens) = item {
            self.verbatim(tokens);
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        if let syn::TraitItem::Verbatim(tokens) = item {
            self.verbatim(tokens);
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.content.is_none() {
            self.out
                .push(item.mod_token.span, "mod …;", keyword_reason("mod"));
        }
        self.unsafe_kw(item.unsafety.as_ref(), "unsafe");
        visit::visit_item_mod(self, item);
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        self.out.push(
            item.extern_token.span,
            "extern crate",
            keyword_reason("extern"),
        );
        visit::visit_item_extern_crate(self, item);
    }

    fn visit_item_foreign_mod(&mut self, item: &'ast syn::ItemForeignMod) {
        self.unsafe_kw(item.unsafety.as_ref(), "unsafe extern");
        self.out.push(
            item.abi.extern_token.span,
            "extern block",
            keyword_reason("extern"),
        );
        visit::visit_item_foreign_mod(self, item);
    }

    fn visit_signature(&mut self, sig: &'ast syn::Signature) {
        if let syn::Safety::Unsafe(t) = &sig.safety {
            self.out.push(t.span, "unsafe fn", keyword_reason("unsafe"));
        }
        if let Some(abi) = &sig.abi {
            self.out
                .push(abi.extern_token.span, "extern fn", keyword_reason("extern"));
        }
        visit::visit_signature(self, sig);
    }

    fn visit_type_fn_ptr(&mut self, ty: &'ast syn::TypeFnPtr) {
        self.unsafe_kw(ty.unsafety.as_ref(), "unsafe fn");
        if let Some(abi) = &ty.abi {
            self.out
                .push(abi.extern_token.span, "extern fn", keyword_reason("extern"));
        }
        visit::visit_type_fn_ptr(self, ty);
    }

    fn visit_expr_unsafe(&mut self, expr: &'ast syn::ExprUnsafe) {
        self.out.push(
            expr.unsafe_token.span,
            "unsafe block",
            keyword_reason("unsafe"),
        );
        visit::visit_expr_unsafe(self, expr);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        self.unsafe_kw(item.unsafety.as_ref(), "unsafe impl");
        visit::visit_item_impl(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.unsafe_kw(item.unsafety.as_ref(), "unsafe trait");
        visit::visit_item_trait(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if let Some(id) = item.mac.path.get_ident()
            && id == "macro_rules"
        {
            self.out.push(
                id.span(),
                "macro_rules!",
                "macro definitions are not allowed (D30)".to_owned(),
            );
        }
        visit::visit_item_macro(self, item);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.use_tree(&item.tree, None);
        visit::visit_item_use(self, item);
    }
}

#[cfg(test)]
pub(crate) mod tests;
