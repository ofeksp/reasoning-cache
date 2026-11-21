//! §2.1 `convert(value, target)`: deterministic type conversion, no model (D26).
//!
//! Targets: `"integer"`, `"number"`, `"string"`, `"boolean"` (exact, lower-case). Strings are
//! trimmed. A numeric string is JSON number syntax with optional `,` thousands separators in
//! groups of three and an optional trailing `%` (a fraction, `"50%"` → 0.5, unless
//! `HostConfig::convert_percent_as_fraction` is off). `"integer"` accepts a number with no
//! fractional part (within ±2^53 for floats); `"boolean"` accepts `true`/`yes`/`y`/`1` and
//! `false`/`no`/`n`/`0` (any case) and the numbers 1 and 0. `null`, arrays and objects never
//! convert. Anything else fails, and `smart-convert` then asks the model.

use arc_core::Value;
use serde_json::Number;

/// Why [`convert`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConvertError {
    /// `target` is not one of the known targets (`unsupported` to the guest).
    UnknownTarget,
    /// The value has no conversion to the target (`invalid-json` to the guest).
    Failed(&'static str),
}

/// Largest integer an `f64` holds exactly.
const MAX_EXACT_F64: f64 = 9_007_199_254_740_992.0;

/// Converts `value` to `target` (§2.1 `convert`; D26), deterministically.
pub(crate) fn convert(
    value: &Value,
    target: &str,
    percent_as_fraction: bool,
) -> Result<Value, ConvertError> {
    let number = |v: &Value| match v {
        Value::Number(n) => Ok(n.clone()),
        Value::String(s) => parse_number(s, percent_as_fraction),
        _ => Err(ConvertError::Failed("not a number or a numeric string")),
    };
    match target {
        "number" => number(value).map(Value::Number),
        "integer" => number(value).and_then(|n| integral(&n)).map(Value::Number),
        "boolean" => boolean(value).map(Value::Bool),
        "string" => match value {
            Value::String(s) => Ok(Value::String(s.clone())),
            Value::Number(n) => Ok(Value::String(n.to_string())),
            Value::Bool(b) => Ok(Value::String(b.to_string())),
            _ => Err(ConvertError::Failed(
                "null, arrays and objects have no string form",
            )),
        },
        _ => Err(ConvertError::UnknownTarget),
    }
}

/// `n` as an integer, if it has no fractional part.
fn integral(n: &Number) -> Result<Number, ConvertError> {
    if n.is_i64() || n.is_u64() {
        return Ok(n.clone());
    }
    match n.as_f64() {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "integral and within ±2^53, so exact"
        )]
        Some(f) if f.fract() == 0.0 && f.abs() <= MAX_EXACT_F64 => Ok(Number::from(f as i64)),
        _ => Err(ConvertError::Failed("not an integer")),
    }
}

fn boolean(value: &Value) -> Result<bool, ConvertError> {
    let fail = ConvertError::Failed("not a boolean word");
    match value {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => match n.as_u64() {
            Some(1) => Ok(true),
            Some(0) => Ok(false),
            _ => Err(fail),
        },
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "y" | "1" => Ok(true),
            "false" | "no" | "n" | "0" => Ok(false),
            _ => Err(fail),
        },
        _ => Err(fail),
    }
}

/// A numeric string (see the module docs).
fn parse_number(text: &str, percent_as_fraction: bool) -> Result<Number, ConvertError> {
    let fail = ConvertError::Failed("not a numeric string");
    let text = text.trim();
    let (text, percent) = match text.strip_suffix('%') {
        Some(rest) => (rest.trim_end(), true),
        None => (text, false),
    };
    let plain = strip_thousands(text).ok_or_else(|| fail.clone())?;
    let n: Number = plain.parse().map_err(|_| fail.clone())?;
    if !percent || !percent_as_fraction {
        return Ok(n);
    }
    n.as_f64()
        .map(|f| f / 100.0)
        .and_then(Number::from_f64)
        .ok_or(fail)
}

/// `text` without its `,` thousands separators, or `None` if they are not in groups of three
/// after a first group of one to three digits, all in the integer part.
fn strip_thousands(text: &str) -> Option<String> {
    if !text.contains(',') {
        return Some(text.to_owned());
    }
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != ',')
        .unwrap_or(rest.len());
    let (int, tail) = rest.split_at(end);
    if tail.contains(',') {
        return None;
    }
    let mut groups = int.split(',');
    let first = groups.next()?;
    if first.is_empty() || first.len() > 3 {
        return None;
    }
    let mut out = format!("{sign}{first}");
    for group in groups {
        if group.len() != 3 {
            return None;
        }
        out.push_str(group);
    }
    out.push_str(tail);
    Some(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ConvertError, convert};

    #[test]
    fn table() {
        let fail = Err(ConvertError::Failed(""));
        let cases = [
            // integer
            (json!(3), "integer", Ok(json!(3))),
            (json!(-3), "integer", Ok(json!(-3))),
            (json!(3.0), "integer", Ok(json!(3))),
            (json!(3.5), "integer", fail.clone()),
            (json!("42"), "integer", Ok(json!(42))),
            (json!(" 42 "), "integer", Ok(json!(42))),
            (json!("-7"), "integer", Ok(json!(-7))),
            (json!("1,234"), "integer", Ok(json!(1234))),
            (json!("1,234,567"), "integer", Ok(json!(1_234_567))),
            (json!("-123,456"), "integer", Ok(json!(-123_456))),
            (json!("-1,234.5"), "number", Ok(json!(-1234.5))),
            (json!("-,123"), "integer", fail.clone()),
            (json!("1,234,"), "integer", fail.clone()),
            (json!("1,234.0"), "integer", Ok(json!(1234))),
            (json!("100%"), "integer", Ok(json!(1))),
            (json!("50%"), "integer", fail.clone()),
            (json!("1.5"), "integer", fail.clone()),
            (json!("1e3"), "integer", Ok(json!(1000))),
            (json!("1e400"), "integer", fail.clone()),
            (json!(1e300), "integer", fail.clone()),
            (json!("12,34"), "integer", fail.clone()),
            (json!("1,2345"), "integer", fail.clone()),
            (json!(",123"), "integer", fail.clone()),
            (json!("abc"), "integer", fail.clone()),
            (json!(""), "integer", fail.clone()),
            (json!(true), "integer", fail.clone()),
            (json!(null), "integer", fail.clone()),
            (json!([1]), "integer", fail.clone()),
            // number
            (json!(2.5), "number", Ok(json!(2.5))),
            (json!(7), "number", Ok(json!(7))),
            (json!("1,234.5"), "number", Ok(json!(1234.5))),
            (json!("-0.25"), "number", Ok(json!(-0.25))),
            (json!("50%"), "number", Ok(json!(0.5))),
            (json!("12.5 %"), "number", Ok(json!(0.125))),
            (json!("3"), "number", Ok(json!(3))),
            (json!("NaN"), "number", fail.clone()),
            (json!("inf"), "number", fail.clone()),
            (json!("%"), "number", fail.clone()),
            (json!("1,23.5"), "number", fail.clone()),
            (json!("+5"), "number", fail.clone()),
            (json!(false), "number", fail.clone()),
            (json!({}), "number", fail.clone()),
            // boolean
            (json!(true), "boolean", Ok(json!(true))),
            (json!("Yes"), "boolean", Ok(json!(true))),
            (json!(" TRUE "), "boolean", Ok(json!(true))),
            (json!("no"), "boolean", Ok(json!(false))),
            (json!("y"), "boolean", Ok(json!(true))),
            (json!("N"), "boolean", Ok(json!(false))),
            (json!("1"), "boolean", Ok(json!(true))),
            (json!("on"), "boolean", fail.clone()),
            (json!("t"), "boolean", fail.clone()),
            (json!("false"), "boolean", Ok(json!(false))),
            (json!("0"), "boolean", Ok(json!(false))),
            (json!(1), "boolean", Ok(json!(true))),
            (json!(0), "boolean", Ok(json!(false))),
            (json!(2), "boolean", fail.clone()),
            (json!("maybe"), "boolean", fail.clone()),
            (json!(null), "boolean", fail.clone()),
            // string
            (json!("hi"), "string", Ok(json!("hi"))),
            (json!(12), "string", Ok(json!("12"))),
            (json!(1.5), "string", Ok(json!("1.5"))),
            (json!(false), "string", Ok(json!("false"))),
            (json!(null), "string", fail.clone()),
            (json!([1, 2]), "string", fail.clone()),
            // targets
            (json!(1), "Integer", Err(ConvertError::UnknownTarget)),
            (json!(1), "a date", Err(ConvertError::UnknownTarget)),
            (json!(1), "", Err(ConvertError::UnknownTarget)),
        ];
        for (value, target, expected) in cases {
            let got = convert(&value, target, true);
            match (&got, &expected) {
                (Err(ConvertError::Failed(_)), Err(ConvertError::Failed(_))) => {}
                _ => assert_eq!(got, expected, "convert({value}, {target:?})"),
            }
        }
    }

    #[test]
    fn percent_can_keep_its_number() {
        assert_eq!(convert(&json!("50%"), "number", false), Ok(json!(50)));
        assert_eq!(convert(&json!("50%"), "integer", false), Ok(json!(50)));
        assert_eq!(convert(&json!("12.5%"), "number", false), Ok(json!(12.5)));
    }
}
