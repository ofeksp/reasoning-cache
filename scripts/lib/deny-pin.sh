# shellcheck shell=bash
# The cargo-deny version CI pins (slice tooling/04, A7), read from one source: the
# `cargo-deny@<version>` entry of the comma-separated `tool:` list(s) in
# .github/workflows/ci.yml (today `tool: cargo-nextest,cargo-machete,cargo-deny@0.22.0`). Used by
# scripts/gate (`full` refuses another local version before its first cargo-deny call) and
# scripts/bootstrap.sh (installs that version). Sourced, not run. Bash 3.2 compatible.

# deny_pin <workflow>: prints the pinned version (x.y.z). Fails, saying why on stderr, when no
# `tool:` entry names cargo-deny, more than one does, or its version is not x.y.z.
deny_pin() {
  local wf="$1" line list e found=() v
  [[ -f "$wf" ]] || { echo "deny pin: $wf is missing" >&2; return 1; }
  while IFS= read -r line; do
    list="${line#*tool:}"
    # A YAML comment (whitespace, then #) is not part of the value: CI never sees a pin there.
    list="$(printf '%s' " $list" | sed 's/[[:space:]]#.*$//' | tr -d "\"'")"
    while IFS= read -r e; do
      e="$(printf '%s' "$e" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
      [[ "$e" == cargo-deny || "$e" == cargo-deny@* || "$e" == "cargo-deny "* ]] && found+=("$e")
    done < <(printf '%s\n' "$list" | tr ',' '\n')
  done < <(grep -E '^[[:space:]]*(-[[:space:]]+)?tool:' "$wf" || true)
  if ((${#found[@]} == 0)); then
    echo "deny pin: no cargo-deny@<version> entry in a tool: list of $wf" >&2; return 1
  elif ((${#found[@]} > 1)); then
    echo "deny pin: ${#found[@]} cargo-deny entries in the tool: lists of $wf (${found[*]}); keep one" >&2; return 1
  fi
  v="${found[0]#cargo-deny@}"
  if [[ "${found[0]}" != cargo-deny@* || ! "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "deny pin: cannot read the version of '${found[0]}' in $wf (want cargo-deny@<x.y.z>)" >&2; return 1
  fi
  printf '%s\n' "$v"
}

# deny_version_check <workflow>: 0 when `cargo deny --version` is the version <workflow> pins.
# Otherwise (another version, no cargo-deny, an unreadable version or pin) it says so on stderr,
# naming both versions and how to install the pinned one, and fails.
deny_version_check() {
  local wf="$1" pin out have
  pin="$(deny_pin "$wf")" || { echo "gate: cannot read the cargo-deny version CI pins in $wf: refusing to run cargo-deny" >&2; return 1; }
  local how="cargo binstall -y cargo-deny@$pin (or: cargo install --locked cargo-deny@$pin)"
  if ! out="$(cargo deny --version 2>/dev/null)"; then
    echo "gate: no working cargo-deny (cargo deny --version failed); CI pins $pin ($wf). Install it: $how" >&2; return 1
  fi
  have="$(printf '%s\n' "$out" | sed -n 's/^cargo-deny \([0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)$/\1/p' | head -n 1)"
  if [[ -z "$have" ]]; then
    echo "gate: cannot read the local cargo-deny version from '$(printf '%s' "$out" | head -n 1)'; CI pins $pin ($wf). Install it: $how" >&2
    return 1
  fi
  if [[ "$have" != "$pin" ]]; then
    echo "gate: local cargo-deny is $have, CI pins $pin ($wf): the checks would disagree. Install the pinned one: $how" >&2
    return 1
  fi
}
