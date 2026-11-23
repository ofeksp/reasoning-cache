# shellcheck shell=bash
# gate_env_reset: nothing of an enclosing gate, gate-pr, merge-pr or git hook reaches what this
# shell runs next (slice quality/06, B7 (a); tooling/01 A14, tooling/03 r4). Unsets git's
# repository variables (`git rev-parse --local-env-vars`: GIT_DIR, GIT_WORK_TREE, ...), every
# GATE_*, MERGE_PR_*, PRE_COMMIT_* and PRE_PUSH_* variable, and the cargo build redirections
# CARGO_INCREMENTAL, CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR, CARGO_BUILD_BUILD_DIR. Everything
# else stays, the slot's job cap (CARGO_BUILD_JOBS, NEXTEST_TEST_THREADS, RUST_TEST_THREADS)
# included. Sourced by scripts/lib/script-pool.sh (each script-test job) and by the script tests
# that run gates, which set what they need themselves afterwards. Bash 3.2 compatible.
gate_env_reset() {
  # shellcheck disable=SC2046 # one variable name per word
  unset $(git rev-parse --local-env-vars) \
    $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') \
    CARGO_INCREMENTAL CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
}
