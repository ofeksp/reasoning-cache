The arc_guest SDK, exact signatures (`Value` is `serde_json::Value`, also exported as
`arc_guest::Value`):

```rust
use arc_guest::{Entry, Error, HostError, Outputs, Value, call, load, narrate, store};
use arc_guest::host::Loaded; // `Loaded` is not at the crate root

pub fn load(query: &str) -> Result<Option<Entry>, Error>
pub fn store(description: &str, value: &Value) -> Result<(), Error>
pub fn narrate(text: &str) -> Result<(), Error>
pub fn call(description: &str, payload: &Value) -> Result<Outputs, Error>

#[non_exhaustive]
pub struct Entry {
    pub description: String,
    pub value: Value,
    pub score: f32,
}

impl Outputs {
    pub fn load(&self, query: &str) -> Result<Option<Loaded>, HostError>
    pub fn get(&self, description: &str) -> Result<Option<String>, HostError>
    pub fn to_json(&self) -> Result<String, HostError>
}

pub struct Loaded {
    pub description: String,
    pub value: String,
    pub score: f32,
}

pub enum HostError {
    // six variants, each holding a message `String`
}

#[non_exhaustive]
pub enum Error {
    Host(HostError),
    Json(serde_json::Error),
}

impl From<HostError> for Error
impl From<serde_json::Error> for Error
impl From<Error> for String
```

- The `use` lines give each name's path; import only what the file uses.
- `load`, `store`, `narrate` and `call` are the helpers: they return `arc_guest::Error`, and
  `?` turns it into `run`'s `String` error (`impl From<Error> for String`).
- `call` returns the callee's `Outputs`. Its methods return a bare `HostError`, and there is no
  `From<HostError> for String`, so `?` alone does not compile on them: convert first with
  `.map_err(Error::from)?` (`HostError` to `Error`, which `?` turns into `String`). `get` takes
  an output's exact description, `load` finds one by meaning, `to_json` returns all of them as
  one object.
- Every `String` an `Outputs` method returns (the `get` and `to_json` results and
  `Loaded.value`) is JSON text, not a `Value`: parse it with
  `serde_json::from_str::<Value>(&text).map_err(Error::from)?`.
- `Entry` and `Error` are `#[non_exhaustive]`: read an `Entry`'s fields as `entry.value` (a
  struct pattern needs `..`), and a `match` on an `Error` needs a `_` arm.
- `get` and `load` return `Ok(None)` when no output matches: handle it, e.g. with
  `.ok_or("message")?`, after converting the error.

A complete root-style function: it loads its inputs, calls a callee, reads one of its outputs
with `get`, narrates and stores its result.

```rust
use arc_guest::{Error, Value, call, load, narrate, store};
use serde_json::json;

pub fn run() -> Result<(), String> {
    let price = load("price of one ticket")?
        .ok_or("no input matches \"price of one ticket\"")?
        .value;
    let count = load("number of tickets bought")?
        .ok_or("no input matches \"number of tickets bought\"")?
        .value;
    narrate(&format!("{count} tickets at {price} each"))?;
    let outputs = call(
        "the product of two numbers",
        &json!({"first factor": price, "second factor": count}),
    )?;
    // `get` returns Result<Option<String>, HostError>: convert the error, handle the
    // missing output, then parse the JSON text.
    let text = outputs
        .get("the product")
        .map_err(Error::from)?
        .ok_or("the callee stored no \"the product\"")?;
    let total: Value = serde_json::from_str(&text).map_err(Error::from)?;
    narrate(&format!("{count} × {price} = {total} in total"))?;
    store("total cost of the tickets", &total)?;
    Ok(())
}
```
