//! Test fixture (D29 shared per-invocation counters): loads "the script" (one embedder call)
//! and runs it, a JSON array of host calls:
//!
//! - `{"load": q}`, `{"store": [d, v]}` (`v` is sent as JSON text), `{"narrate": t}`;
//! - `{"do": [d, payload]}` keeps the returned `outputs` handle; `{"drop": i}` drops handle
//!   `i`; `{"outputs_load": [i, q]}` loads from handle `i` and stores the value as `loaded: q`
//!   (or `null` as `missed: q`); `{"get": [i, d]}` and `{"to_json": i}` read handle `i`;
//! - `{"alloc": n}` keeps `n` MiB of linear memory alive; `{"spin": n}` loops `n` times;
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

/// The live handle at index `i`.
fn handle<'a>(handles: &'a [Option<Outputs>], i: &Value) -> Result<&'a Outputs, String> {
    handles
        .get(index(i)?)
        .and_then(Option::as_ref)
        .ok_or_else(|| "no such handle".to_owned())
}

/// Runs one op. `Ok(Err(..))` is a host refusal; `Err(..)` is a malformed script.
fn step(
    op: &Value,
    handles: &mut Vec<Option<Outputs>>,
    held: &mut Vec<Vec<u8>>,
) -> Result<Result<(), String>, String> {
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
            let outputs = handle(handles, &i)?;
            let q = text(&q)?;
            match outputs.load(q) {
                Ok(Some(hit)) => host::store(&format!("loaded: {q}"), &hit.value)
                    .map_or_else(refused, |()| Ok(Ok(()))),
                Ok(None) => host::store(&format!("missed: {q}"), "null")
                    .map_or_else(refused, |()| Ok(Ok(()))),
                Err(e) => refused(e),
            }
        }
        "get" => {
            let (i, d) = pair(arg)?;
            handle(handles, &i)?
                .get(text(&d)?)
                .map_or_else(refused, |_| Ok(Ok(())))
        }
        "to_json" => handle(handles, arg)?
            .to_json()
            .map_or_else(refused, |_| Ok(Ok(()))),
        "alloc" => {
            let mib = arg.as_u64().ok_or("alloc takes MiB")? as usize;
            held.push(std::hint::black_box(vec![1u8; mib << 20]));
            Ok(Ok(()))
        }
        "spin" => {
            let n = arg.as_u64().ok_or("spin takes a count")?;
            let mut x: u64 = 0;
            for _ in 0..n {
                x = std::hint::black_box(x.wrapping_add(1));
            }
            Ok(Ok(()))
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
    let mut held = Vec::new();
    for (k, op) in ops.iter().enumerate() {
        if let Some([n, inner]) = op
            .get("repeat")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        {
            let n = n.as_u64().ok_or("repeat count is not a number")?;
            for i in 0..n {
                if let Err(e) = step(&substitute(inner, i), &mut handles, &mut held)? {
                    return Err(format!("op {k}.{i}: {e}"));
                }
            }
        } else if let Err(e) = step(op, &mut handles, &mut held)? {
            return Err(format!("op {k}: {e}"));
        }
    }
    Ok(())
}

arc_guest::export_function!(run);
