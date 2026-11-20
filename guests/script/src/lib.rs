//! Test fixture (D29 shared per-invocation counters): loads "the script" (one embedder call)
//! and runs it, a JSON array of host calls:
//!
//! - `{"load": q}`, `{"store": [d, v]}` (`v` is sent as JSON text), `{"narrate": t}`;
//! - `{"do": [d, payload]}` keeps the returned `outputs` handle; `{"drop": i}` drops handle
//!   `i`; `{"outputs_load": [i, q]}` loads from handle `i`;
//! - `{"repeat": [n, op]}` runs `op` `n` times, with `{i}` in its strings replaced by the
//!   repetition number.
//!
//! The first refused call ends the run with `Err("op <k>[.<rep>]: <host error>")`, so a caller
//! sees it as `callee-failed` and the test sees the whole chain in `ExecError::Guest`.

use arc_guest::host::{self, Outputs};
use arc_guest::{HostError, Value};

fn describe(e: &HostError) -> String {
    match e {
        HostError::NotFound(m) => format!("not-found({m})"),
        HostError::InvalidJson(_) => "invalid-json".into(),
        HostError::Limit(_) => "limit".into(),
        HostError::CalleeFailed(m) => format!("callee-failed({m})"),
        HostError::Unsupported(_) => "unsupported".into(),
        HostError::Llm(_) => "llm".into(),
    }
}

fn substitute(v: &Value, i: u64) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace("{i}", &i.to_string())),
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute(x, i)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.replace("{i}", &i.to_string()), substitute(x, i)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn text(v: &Value) -> Result<&str, String> {
    v.as_str().ok_or_else(|| format!("not a string: {v}"))
}

fn index(v: &Value) -> Result<usize, String> {
    v.as_u64()
        .map(|n| n as usize)
        .ok_or_else(|| format!("not an index: {v}"))
}

/// Runs one op. `Ok(Err(..))` is a host refusal; `Err(..)` is a malformed script.
fn step(op: &Value, handles: &mut Vec<Option<Outputs>>) -> Result<Result<(), String>, String> {
    let (name, arg) = op
        .as_object()
        .and_then(|o| o.iter().next())
        .ok_or_else(|| format!("bad op: {op}"))?;
    let pair = |a: &Value| -> Result<(Value, Value), String> {
        match a.as_array().map(Vec::as_slice) {
            Some([x, y]) => Ok((x.clone(), y.clone())),
            _ => Err(format!("{name} takes a pair")),
        }
    };
    let refused = |e: HostError| Ok(Err(describe(&e)));
    match name.as_str() {
        "load" => host::load(text(arg)?).map_or_else(refused, |_| Ok(Ok(()))),
        "narrate" => host::narrate(text(arg)?).map_or_else(refused, |()| Ok(Ok(()))),
        "store" => {
            let (d, v) = pair(arg)?;
            host::store(text(&d)?, &v.to_string()).map_or_else(refused, |()| Ok(Ok(())))
        }
        "do" => {
            let (d, p) = pair(arg)?;
            match host::do_(text(&d)?, &p.to_string()) {
                Ok(outputs) => {
                    handles.push(Some(outputs));
                    Ok(Ok(()))
                }
                Err(e) => refused(e),
            }
        }
        "drop" => {
            let slot = handles.get_mut(index(arg)?).ok_or("no such handle")?;
            drop(slot.take());
            Ok(Ok(()))
        }
        "outputs_load" => {
            let (i, q) = pair(arg)?;
            let outputs = handles
                .get(index(&i)?)
                .and_then(Option::as_ref)
                .ok_or("no such handle")?;
            outputs.load(text(&q)?).map_or_else(refused, |_| Ok(Ok(())))
        }
        _ => Err(format!("unknown op {name}")),
    }
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let script = arc_guest::load("the script")
        .map_err(|e| e.to_string())?
        .ok_or("no script")?
        .value;
    let ops = script.as_array().ok_or("the script is not an array")?;
    let mut handles = Vec::new();
    for (k, op) in ops.iter().enumerate() {
        if let Some([n, inner]) = op
            .get("repeat")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        {
            let n = n.as_u64().ok_or("repeat count is not a number")?;
            for i in 0..n {
                if let Err(e) = step(&substitute(inner, i), &mut handles)? {
                    return Err(format!("op {k}.{i}: {e}"));
                }
            }
        } else if let Err(e) = step(op, &mut handles)? {
            return Err(format!("op {k}: {e}"));
        }
    }
    Ok(())
}

arc_guest::export_function!(run);
