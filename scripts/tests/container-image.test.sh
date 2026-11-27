#!/usr/bin/env bash
# gate-weight: 20
# Tests for scripts/container-image (M5/02 D2) against a stub arc and a stub runtime: the
# all-zero base digest is refused before any build, the label and tag come from
# `arc container-context`, one deadline stops a hanging context, build or inspect, and the
# image's size is printed. Run: scripts/tests/container-image.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../container-image"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
label="sha256:$(printf 'b%.0s' {1..64})"
zeros="$(printf '0%.0s' {1..64})"
real="$(printf 'c%.0s' {1..64})"

# stub arc: writes a context whose Containerfile pins $DIGEST; sleeps when SLOW=context.
cat >"$tmp/arc" <<EOF
#!/bin/sh
[ "\$1" = container-context ] || exit 9
[ "\${SLOW:-}" = context ] && exec sleep 30
mkdir -p "\$2" && echo "FROM base@sha256:\$DIGEST" >"\$2/Containerfile"
printf 'image localhost/arc-guest-build:d60\nlabel $label\n'
EOF
# stub runtime: records its calls; sleeps in the step SLOW names.
cat >"$tmp/docker" <<EOF
#!/bin/sh
echo "\$*" >>"$tmp/calls"
case "\$1" in
  build) [ "\${SLOW:-}" = build ] && exec sleep 30
         if [ "\${FAIL:-}" = build ]; then
           i=0; while [ \$i -lt 100 ]; do echo "step \$i of the engine build" >&2; i=\$((i+1)); done
           printf 'ERROR: failed to solve\033[31m: exit code 1\n' >&2; exit 1
         fi
         if [ "\${FAIL:-}" = longline ]; then
           head -c 1048576 /dev/zero | tr '\0' x >&2; echo "LONG-LINE-END-MARKER" >&2; exit 1
         fi
         echo "engine says: build finished OK-MARKER" >&2
         exit 0 ;;
  image) [ "\${SLOW:-}" = inspect ] && exec sleep 30; echo 123456 ;;
esac
EOF
chmod +x "$tmp/arc" "$tmp/docker"
run() { # extra env assignments...
  rm -f "$tmp/calls"
  local rc=0
  env ARC="$tmp/arc" ARC_CONTAINER_RUNTIME="$tmp/docker" "$@" "$script" >"$tmp/out" 2>&1 || rc=$?
  echo "$rc"
}

rc=$(run DIGEST="$zeros")
[ "$rc" = 1 ] && grep -q placeholder "$tmp/out" && [ ! -e "$tmp/calls" ] &&
  ok "all-zero digest refused before any runtime call" || { bad "placeholder (rc $rc)"; cat "$tmp/out"; }

rc=$(run DIGEST="$real")
grep -q -- "build --pull --label org.reasoning-cache.inputs=$label --tag localhost/arc-guest-build:d60" "$tmp/calls" &&
  [ "$rc" = 0 ] && ok "labelled and tagged from arc container-context" || { bad "label (rc $rc)"; cat "$tmp/out" "$tmp/calls"; }
grep -q "123456 bytes" "$tmp/out" && ok "prints the image size" || bad "size"
grep -q "build finished OK-MARKER" "$tmp/out" && ok "shows the engine's output on success" ||
  { bad "success output"; cat "$tmp/out"; }

# M5/02b D1, Codex M9: one 1 MiB line is cut to the byte bound; its end survives.
rc=$(run DIGEST="$real" FAIL=longline)
size=$(wc -c <"$tmp/out" | tr -d ' ')
[ "$rc" = 1 ] && grep -q "LONG-LINE-END-MARKER" "$tmp/out" && [ "$size" -lt 20000 ] &&
  ok "a huge output line is bounded by bytes ($size bytes shown)" || { bad "byte bound (rc $rc, $size bytes)"; head -c 2000 "$tmp/out"; }

for step in context build inspect; do
  start=$(date +%s)
  rc=$(run DIGEST="$real" SLOW="$step" ARC_IMAGE_TIMEOUT=2)
  took=$(($(date +%s) - start))
  [ "$rc" = 1 ] && grep -q deadline "$tmp/out" && [ "$took" -lt 15 ] &&
    ok "the one deadline stops a hanging $step ($took s)" || { bad "deadline $step (rc $rc, $took s)"; cat "$tmp/out"; }
done

# M5/02b D1: a failed image build shows a bounded tail of the engine's output, control
# characters removed.
rc=$(run DIGEST="$real" FAIL=build)
[ "$rc" = 1 ] && grep -q "the image build failed" "$tmp/out" &&
  grep -q "ERROR: failed to solve\[31m: exit code 1" "$tmp/out" &&
  ! grep -q "$(printf '\033')" "$tmp/out" &&
  grep -q "step 99 of the engine build" "$tmp/out" && grep -q "step 41 of the engine build" "$tmp/out" &&
  ! grep -q "step 40 of the engine build" "$tmp/out" &&
  ok "a failed build shows the last 60 lines of the engine's output" || { bad "build output tail (rc $rc)"; cat "$tmp/out"; }

rc=$(run DIGEST=x ARC_IMAGE_TIMEOUT=soon)
[ "$rc" = 1 ] && grep -q "whole seconds" "$tmp/out" && ok "bad deadline refused" || bad "bad deadline"
exit "$fail"
