# shellcheck shell=bash
# gate_env_reset: nothing of an enclosing gate, gate-pr, merge-pr or git hook reaches what this
# shell runs next (quality/06 B7 (a); tooling/01 A14, tooling/03 r4): unsets git's local env vars
# (GIT_DIR, ...), every GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_* variable and CARGO_INCREMENTAL,
# CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR, CARGO_BUILD_BUILD_DIR. The rest stays, the job cap
# (CARGO_BUILD_JOBS, NEXTEST_TEST_THREADS, RUST_TEST_THREADS) included. Bash 3.2 compatible.
gate_env_reset() {
  # shellcheck disable=SC2046 # one variable name per word
  unset $(git rev-parse --local-env-vars) \
    $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') \
    CARGO_INCREMENTAL CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
}
