//! The process environment as `arc` reads it (D53 b). A variable whose name starts with `ARC_`
//! or `ANTHROPIC_` and whose value is not UTF-8 is an error naming only the variable, never a
//! silent "unset" (a malformed `ARC_MONTHLY_BUDGET_USD` must not become the default ceiling).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;

use arc_build::display_safe;

/// Prefixes of the variables `arc` and its libraries read.
const OURS: [&str; 2] = ["ARC_", "ANTHROPIC_"];

/// A snapshot of the environment. `Debug` lists variable names only, never values (the API
/// key is one of them).
pub struct Env {
    vars: HashMap<String, String>,
    /// `ARC_*`/`ANTHROPIC_*` variables whose name or value is not UTF-8 (escaped names).
    not_utf8: Vec<String>,
}

impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<&str> = self.vars.keys().map(String::as_str).collect();
        names.sort_unstable();
        f.debug_struct("Env")
            .field("names", &names)
            .field("not_utf8", &self.not_utf8)
            .finish()
    }
}

impl Env {
    /// The process environment.
    pub fn from_process() -> Self {
        Self::from_vars(std::env::vars_os())
    }

    /// An environment of `vars` (name, value) pairs.
    pub fn from_vars(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        let mut env = Self {
            vars: HashMap::new(),
            not_utf8: Vec::new(),
        };
        for (name, value) in vars {
            let ours = |name: &str| OURS.iter().any(|p| name.starts_with(p));
            match (name.into_string(), value.into_string()) {
                (Ok(name), Ok(value)) => {
                    env.vars.insert(name, value);
                }
                (Ok(name), Err(_)) => {
                    if ours(&name) {
                        env.not_utf8.push(display_safe(&name));
                    }
                }
                (Err(name), _) => {
                    let name = name.to_string_lossy();
                    if ours(&name) {
                        env.not_utf8.push(display_safe(&name));
                    }
                }
            }
        }
        env.not_utf8.sort_unstable();
        env
    }

    /// The value of `name`, if set and UTF-8.
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    /// An error naming every `ARC_*`/`ANTHROPIC_*` variable that is not UTF-8 (never its value).
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.not_utf8.is_empty() {
            return Ok(());
        }
        Err(format!(
            "environment variable(s) not valid UTF-8: {} (fix or unset them)",
            self.not_utf8.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::ffi::OsStringExt as _;

    use super::*;

    fn pair(name: &[u8], value: &[u8]) -> (OsString, OsString) {
        (
            OsString::from_vec(name.to_vec()),
            OsString::from_vec(value.to_vec()),
        )
    }

    #[test]
    fn a_non_utf8_value_of_ours_is_an_error_naming_only_the_variable() {
        let env = Env::from_vars([
            pair(b"ARC_MONTHLY_BUDGET_USD", b"5\xff"),
            pair(b"ANTHROPIC_API_KEY", b"k\xfe-secret"),
            pair(b"ARC_LIVE", b"0"),
            pair(b"OTHER", b"\xff"),
        ]);
        let e = env.check().unwrap_err();
        assert_eq!(
            e,
            "environment variable(s) not valid UTF-8: ANTHROPIC_API_KEY, ARC_MONTHLY_BUDGET_USD \
             (fix or unset them)"
        );
        assert!(!e.contains("secret") && !e.contains('5'), "{e}");
        assert_eq!(env.get("ARC_LIVE").as_deref(), Some("0"));
        assert_eq!(env.get("ARC_MONTHLY_BUDGET_USD"), None);
        assert!(!format!("{env:?}").contains('0'), "{env:?}");
    }

    /// M4/16 B3: a non-UTF-8 `ARC_ALLOW_HOST_BUILD` is an error for every build (D53's rule,
    /// checked before the command runs, so for replayed builds too), never read as unset.
    #[test]
    fn a_non_utf8_host_build_opt_in_is_an_error() {
        let env = Env::from_vars([pair(b"ARC_ALLOW_HOST_BUILD", b"1\xff")]);
        assert_eq!(
            env.check().unwrap_err(),
            "environment variable(s) not valid UTF-8: ARC_ALLOW_HOST_BUILD (fix or unset them)"
        );
        assert_eq!(env.get("ARC_ALLOW_HOST_BUILD"), None);
    }

    #[test]
    fn utf8_values_and_other_variables_pass() {
        let env = Env::from_vars([pair(b"ARC_X", b"y"), pair(b"LANG", b"\xff")]);
        env.check().unwrap();
        assert_eq!(env.get("ARC_X").as_deref(), Some("y"));
        let env = Env::from_vars([pair(b"ARC_\xff\x1b", b"v")]);
        assert_eq!(
            env.check().unwrap_err(),
            "environment variable(s) not valid UTF-8: ARC_\u{fffd}\\u{1b} (fix or unset them)"
        );
    }
}
