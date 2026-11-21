//! Test fixture (M3/04): loads "the script" and runs it, a JSON array of primitive calls
//! (§2.1; D26):
//!
//! - `{"lm": prompt}`, `{"extract": [text, description]}`, `{"invoke_tool": [name, args]}`;
//! - `{"convert": [value, target]}`, `{"smart_convert": [value, target]}`;
//! - `{"do": [description, payload]}` calls a function and keeps its outputs as one object;
//! - `{"repeat": [n, op]}` runs `op` `n` times.
//!
//! JSON-typed arguments (`args`, `value`, `payload`) are strings sent to the host verbatim, so
//! a test can send invalid or oversized JSON. Every call's outcome is stored under
//! `result <k>` (`result <k>.<rep>` inside a `repeat`): `{"ok": v}` (an `lm` text as a string,
//! JSON results parsed, a `do` result as its outputs object) or `{"err": kind, "msg": m}`.
//! A refusal does not end the run: the guest records it and goes on.

use arc_guest::host;
use arc_guest::{HostError, Value};

fn text(v: &Value) -> Result<&str, String> {
    v.as_str().ok_or_else(|| format!("not a string: {v}"))
}

fn err(e: HostError) -> Value {
    let (kind, msg) = match e {
        HostError::NotFound(m) => ("not-found", m),
        HostError::InvalidJson(m) => ("invalid-json", m),
        HostError::Limit(m) => ("limit", m),
        HostError::CalleeFailed(m) => ("callee-failed", m),
        HostError::Unsupported(m) => ("unsupported", m),
        HostError::Llm(m) => ("llm", m),
    };
    serde_json::json!({ "err": kind, "msg": msg })
}

/// A JSON-text result: parsed into `{"ok": v}`, or `{"ok-unparsed": text}` if the host ever
/// returned invalid JSON.
fn json(r: Result<String, HostError>) -> Value {
    match r {
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(v) => serde_json::json!({ "ok": v }),
            Err(_) => serde_json::json!({ "ok-unparsed": t }),
        },
        Err(e) => err(e),
    }
}

/// Runs one op and returns its outcome. `Err(..)` is a malformed script.
fn step(op: &Value) -> Result<Value, String> {
    let (name, arg) = op
        .as_object()
        .and_then(|o| o.iter().next())
        .ok_or_else(|| format!("bad op: {op}"))?;
    let pair = || -> Result<(&str, &str), String> {
        match arg.as_array().map(Vec::as_slice) {
            Some([x, y]) => Ok((text(x)?, text(y)?)),
            _ => Err(format!("{name} takes a pair of strings")),
        }
    };
    Ok(match name.as_str() {
        "lm" => match host::lm(text(arg)?) {
            Ok(t) => serde_json::json!({ "ok": t }),
            Err(e) => err(e),
        },
        "extract" => {
            let (t, d) = pair()?;
            json(host::extract(t, d))
        }
        "convert" => {
            let (v, target) = pair()?;
            json(host::convert(v, target))
        }
        "smart_convert" => {
            let (v, target) = pair()?;
            json(host::smart_convert(v, target))
        }
        "invoke_tool" => {
            let (n, args) = pair()?;
            json(host::invoke_tool(n, args))
        }
        "do" => {
            let (d, payload) = pair()?;
            json(host::do_(d, payload).and_then(|outputs| outputs.to_json()))
        }
        _ => return Err(format!("unknown op {name}")),
    })
}

fn record(key: &str, outcome: &Value) -> Result<(), String> {
    arc_guest::store(key, outcome).map_err(|e| e.to_string())
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let script = arc_guest::load("the script")
        .map_err(|e| e.to_string())?
        .ok_or("no script")?
        .value;
    let ops = script.as_array().ok_or("the script is not an array")?;
    for (k, op) in ops.iter().enumerate() {
        if let Some([n, inner]) = op
            .get("repeat")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        {
            let n = n.as_u64().ok_or("repeat count is not a number")?;
            for i in 0..n {
                record(&format!("result {k}.{i}"), &step(inner)?)?;
            }
        } else {
            record(&format!("result {k}"), &step(op)?)?;
        }
    }
    Ok(())
}

arc_guest::export_function!(run);
