//! The Q6 spike (D65, slice M5/06): S, B's Phases 1–4 on S's reply, J and T once each on the
//! **configured production models**, under a hard $4.00 cap, recorded as replay fixtures
//! ([`q6_spike`] documents the plan and the report).
//!
//! **Costs money.** Only the user starts it, by hand, with the command in D65 and the handoff
//! (`ARC_LIVE=1 ARC_Q6_SPIKE=1 ARC_BUDGET_USD=4`, `--run-ignored only -E
//! 'binary(=e2e_q6_spike)' --retries 0`); agents never. Opt-in (A2): without `ARC_Q6_SPIKE=1` it
//! makes no call, touches no file and passes with a "skipped" line, so a plain `scripts/gate
//! live` neither spends on it nor re-records its fixtures. Then it refuses before any call
//! without `ARC_LIVE=1`, `ANTHROPIC_API_KEY` or a valid `ARC_BUDGET_USD`, and if
//! `tests/fixtures/q6_spike/` exists and is not empty (delete it to re-record). The key comes
//! from the process environment; nothing here reads `.env`.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

mod live_lite;
mod q6_spike;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends real money (cap $4.00) on the production models; the user runs it by hand with ARC_Q6_SPIKE=1 (D65)"]
async fn q6_spike() {
    let env = |k: &str| std::env::var(k).ok();
    let dir = q6_spike::fixtures_dir();
    let Some((client, cap)) =
        q6_spike::start(env, &dir).unwrap_or_else(|e| panic!("Q6 spike setup refused: {e}"))
    else {
        println!(
            "skipped: {} is not 1 (D65: the Q6 spike is opt-in)",
            q6_spike::OPT_IN
        );
        return;
    };
    // `start` refused without a non-blank key, so it is set here.
    let secret = env("ANTHROPIC_API_KEY").unwrap_or_default();
    let recording = q6_spike::Recording { dir, secret };
    let run = q6_spike::run(client, cap, Some(recording)).await;
    println!("{}", run.report);
    if let Err(e) = &run.written {
        panic!("Q6 spike: {} was not written: {e}", q6_spike::REPORT_FILE);
    }
    assert!(
        run.passed,
        "Q6 spike failed; the report above lists each step's outcome"
    );
}
