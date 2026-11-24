#!/usr/bin/env bash
# gate-weight: 5
# Offline tests for scripts/fetch-model.sh (spec M5/01 A5; round-1 review: Codex B1, B2, M6,
# security n1, n3). A stub `curl` on PATH serves files from a throwaway directory; nothing touches
# the network or models/. The dummy token is a sentinel that must never show up in the script's
# output, in an xtrace, or in curl's argv.
# Run: scripts/tests/fetch-model.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
script="$root/scripts/fetch-model.sh"
configs="$root/crates/arc-embed/tests/fixtures/embeddinggemma/config"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
sentinel="hf_SENTINELtoken0123456789abcdefXYZ"
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

mkdir -p "$t/bin" "$t/serve" "$t/calls"
cat >"$t/bin/curl" <<'STUB'
#!/usr/bin/env bash
# Stub curl: records argv (one file per call), reads the config from stdin, serves
# $SERVE/<remote path with / as _>; `<key>.stream` serves an endless body.
n="$(ls "$CALLS" | wc -l | tr -d ' ')"
printf '%s\n' "$@" >"$CALLS/argv.$n"
cat >"$CALLS/config.$n"
url="${*: -1}"
key="${url#*/resolve/*/}"
key="${key//\//_}"
if [[ -f "$SERVE/$key.stream" ]]; then yes 0123456789 | head -c 5000000 || exit 23; exit 0; fi
# `<key>.flaky`: the first request sends half the body and fails (curl 18, partial file).
if [[ -f "$SERVE/$key.flaky" ]]; then
  rm "$SERVE/$key.flaky"; head -c 700 "$SERVE/$key"; exit 18
fi
[[ -f "$SERVE/$key" ]] || { echo "curl: (22) The requested URL returned error: 404" >&2; exit 22; }
cat "$SERVE/$key"
STUB
chmod +x "$t/bin/curl"
export PATH="$t/bin:$PATH" SERVE="$t/serve" CALLS="$t/calls"

serve_configs() {
  cp "$configs/config.json" "$t/serve/config.json"
  cp "$configs/pooling.json" "$t/serve/1_Pooling_config.json"
  cp "$configs/dense1.json" "$t/serve/2_Dense_config.json"
  cp "$configs/dense2.json" "$t/serve/3_Dense_config.json"
}
reset() { rm -rf "$t/serve"/* "$t/calls"/* "$t/dest" "$t/outside" "$t"/dest.tmp.*; }
run() { # run the script (extra args before it, e.g. `bash -x`); output in $t/out, status in $rc
  set +e
  ARC_GEMMA_DIR="$t/dest" "$@" >"$t/out" 2>&1
  rc=$?
  set -e
}
no_sentinel() {
  if grep -rq "$sentinel" "$t/out" "$t"/calls/argv.* 2>/dev/null; then
    fail "$1: the token leaked into output or argv"
  fi
}

# 1. Tracing (bash -x) never shows the token; curl gets -q first and the token only on stdin;
#    an endless body for a 1,488-byte file is cut off and nothing is published.
reset; serve_configs; rm "$t/serve/config.json"; : >"$t/serve/config.json.stream"
HF_TOKEN="$sentinel" run bash -x "$script"
[[ $rc -ne 0 ]] || fail "1: an oversized body must fail"
no_sentinel 1
grep -q "download failed: config.json" "$t/out" || fail "1: $(cat "$t/out")"
[[ "$(head -n 1 "$t/calls/argv.0")" == "-q" ]] || fail "1: curl's first argument must be -q"
grep -q "$sentinel" "$t/calls/config.0" || fail "1: the token must reach curl on stdin"
grep -qx -- "--max-filesize" "$t/calls/argv.0" || fail "1: no --max-filesize"
[[ ! -e "$t/dest/config.json" ]] || fail "1: nothing may be published"
ls "$t"/dest.tmp.* >/dev/null 2>&1 && fail "1: the staging dir must be removed"

# 2. A token with characters that would change the curl config is refused before curl runs.
for bad in 'abc"def' 'abc\def' $'abc\nurl = "x"' 'abc def'; do
  reset; serve_configs
  HF_TOKEN="$bad" run "$script"
  [[ $rc -ne 0 ]] || fail "2: token $(printf %q "$bad") must be refused"
  grep -q "HF_TOKEN may contain only" "$t/out" || fail "2: $(cat "$t/out")"
  [[ -z "$(ls "$t/calls")" ]] || fail "2: curl must not run"
done

# 3. A destination entry that is a symlink (to a directory or a file outside) is refused before
#    any download, and the outside file survives.
for target in dir file; do
  reset; serve_configs
  mkdir -p "$t/dest" "$t/outside/dir"
  printf 'SENTINEL' >"$t/outside/dir/config.json"
  printf 'SENTINEL' >"$t/outside/file"
  if [[ $target == dir ]]; then ln -s "$t/outside/dir" "$t/dest/config.json"
  else ln -s "$t/outside/file" "$t/dest/config.json"; fi
  HF_TOKEN="$sentinel" run "$script"
  [[ $rc -ne 0 ]] || fail "3 ($target): a symlinked entry must be refused"
  grep -q "is a symlink" "$t/out" || fail "3 ($target): $(cat "$t/out")"
  [[ "$(cat "$t/outside/dir/config.json")" == SENTINEL && "$(cat "$t/outside/file")" == SENTINEL ]] ||
    fail "3 ($target): the outside file was changed"
  [[ -z "$(ls "$t/calls")" ]] || fail "3 ($target): nothing may be downloaded"
  no_sentinel 3
done

# 4. A destination entry that is a directory is refused; so is a destination that is a symlink.
reset; serve_configs; mkdir -p "$t/dest/pooling.json"
HF_TOKEN="$sentinel" run "$script"
[[ $rc -ne 0 ]] && grep -q "is not a regular file" "$t/out" || fail "4: $(cat "$t/out")"
reset; serve_configs; mkdir -p "$t/outside"; ln -s "$t/outside" "$t/dest"
HF_TOKEN="$sentinel" run "$script"
[[ $rc -ne 0 ]] && grep -q "is a symlink or not a directory" "$t/out" || fail "4b: $(cat "$t/out")"

# 5. The four small files verify (size, git blob id, SHA-256) with the committed bytes; the run
#    then stops at the missing tokenizer and publishes nothing.
reset; serve_configs
HF_TOKEN="$sentinel" run "$script"
[[ $rc -ne 0 ]] || fail "5: must fail at the missing tokenizer"
grep -q "download failed: tokenizer.json" "$t/out" || fail "5: $(cat "$t/out")"
[[ ! -e "$t/dest/config.json" ]] || fail "5: nothing may be published"
no_sentinel 5

# 6. Same size, other bytes: refused by the git blob id; a short file by its size.
reset; serve_configs
sed 's/true/TRUE/' "$configs/pooling.json" >"$t/serve/1_Pooling_config.json"
HF_TOKEN="$sentinel" run "$script"
grep -q "git blob id mismatch for pooling.json" "$t/out" || fail "6: $(cat "$t/out")"
reset; serve_configs; printf '{}' >"$t/serve/2_Dense_config.json"
HF_TOKEN="$sentinel" run "$script"
grep -q "size mismatch for dense1.json" "$t/out" || fail "6b: $(cat "$t/out")"

# 7. A failed transfer is retried as a fresh attempt into a truncated file: no duplicate bytes
#    (security n7), and curl itself never retries into the pipe.
reset; serve_configs; : >"$t/serve/config.json.flaky"
HF_TOKEN="$sentinel" run "$script"
grep -q "retrying (attempt 2 of 3)" "$t/out" || fail "7: $(cat "$t/out")"
grep -q "download failed: tokenizer.json" "$t/out" || fail "7: config.json must verify: $(cat "$t/out")"
if grep -qx -- "--retry" "$t"/calls/argv.*; then fail "7: curl must not retry into a pipe"; fi
no_sentinel 7

echo "fetch-model tests passed"
