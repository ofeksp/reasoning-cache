#!/usr/bin/env bash
# Tests for scripts/container-image (M5/02 D2) against a stub arc and a stub runtime: the
# all-zero base digest is refused before any build, the label and tag come from
# `arc container-context`, one deadline stops a hanging context, build or inspect, and the
# image's size is printed. Run: scripts/tests/container-image.test.sh
set -euo pipefail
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
  build) [ "\${SLOW:-}" = build ] && exec sleep 30; exit 0 ;;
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

for step in context build inspect; do
  start=$(date +%s)
  rc=$(run DIGEST="$real" SLOW="$step" ARC_IMAGE_TIMEOUT=2)
  took=$(($(date +%s) - start))
  [ "$rc" = 1 ] && grep -q deadline "$tmp/out" && [ "$took" -lt 15 ] &&
    ok "the one deadline stops a hanging $step ($took s)" || { bad "deadline $step (rc $rc, $took s)"; cat "$tmp/out"; }
done

rc=$(run DIGEST=x ARC_IMAGE_TIMEOUT=soon)
[ "$rc" = 1 ] && grep -q "whole seconds" "$tmp/out" && ok "bad deadline refused" || bad "bad deadline"
exit "$fail"
