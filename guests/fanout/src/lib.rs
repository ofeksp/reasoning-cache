//! Test fixture (instance limit, D29 `max_instances`): calls `do("double a number", {...})`
//! sequentially, dropping each `outputs` handle, until the host refuses a call, then narrates
//! how many calls succeeded and how the next one was refused.

/// The semantic function.
pub fn run() -> Result<(), String> {
    let mut done: u32 = 0;
    let refusal = loop {
        if done == 10_000 {
            break "never refused".to_owned();
        }
        match arc_guest::host::do_("double a number", &format!("{{\"the number\": {done}}}")) {
            Ok(outputs) => drop(outputs),
            Err(e) => break arc_guest::Error::Host(e).to_string(),
        }
        done += 1;
    };
    arc_guest::narrate(&format!("{done} calls, then {refusal}")).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);
