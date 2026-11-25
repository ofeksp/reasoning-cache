//! The Q6 spike replayed (D65, slice M5/06, A9): the run recorded in
//! `tests/fixtures/q6_spike/` by the user's live run (`e2e_q6_spike`), replayed offline and free
//! with the same role configs and run settings. It must find every planned request and reproduce
//! the recorded report's replay-stable part (`q6_spike::stable`). Until the fixtures are
//! committed (the directory is missing or empty) it prints a skip line and passes.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

mod live_lite;
mod q6_spike;

#[tokio::test(flavor = "multi_thread")]
async fn q6_spike_replays_the_recorded_run() {
    match q6_spike::replay(&q6_spike::fixtures_dir()).await {
        Ok(q6_spike::Replayed::NoFixtures) => println!("skipped: no Q6 fixtures yet"),
        Ok(q6_spike::Replayed::Run { run, recorded }) => {
            println!("{}", run.report);
            if let Err(e) = q6_spike::check_replay(&run, &recorded) {
                panic!("{e}");
            }
        }
        Err(e) => panic!("Q6 replay: {e}"),
    }
}
