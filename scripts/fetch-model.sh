#!/usr/bin/env bash
# Downloads EmbeddingGemma v1 (google/embeddinggemma-300m) into models/embeddinggemma-300m/
# (gitignored) over HTTPS and verifies every file against the pinned SHA-256 digests in
# config/embeddinggemma-300m.sha256 (D33, D59).
#
# The arc library never downloads anything; this script is the only fetch path. Files are
# downloaded into a fresh temporary directory next to the destination, verified there, and
# only then moved into place, so a failed or tampered download never reaches models/.
# The destination is flat: each repo file is stored under a fixed local name.
#
# Environment:
#   HF_TOKEN            Hugging Face read token (the repo is gated under the Gemma Terms of
#                       Use). Passed to curl on stdin, never on the command line; never
#                       written, logged or printed.
#   ARC_GEMMA_REVISION  40-hex-digit commit to download. Default: the pinned revision below.
#                       Another revision only verifies if its files equal the pinned ones.
#   ARC_GEMMA_DIR       Destination (default models/embeddinggemma-300m)
#
# Usage: HF_TOKEN=... scripts/fetch-model.sh
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

repo="google/embeddinggemma-300m"
pinned_rev="57c266a740f537b4dc058e1b0cda161fd15afa75"
rev="${ARC_GEMMA_REVISION:-$pinned_rev}"
dest="${ARC_GEMMA_DIR:-models/embeddinggemma-300m}"
sums="config/embeddinggemma-300m.sha256"

# remote path : local name : git blob id the Hub lists for the pinned revision ("-" for LFS
# files, whose pinned SHA-256 is their LFS digest).
files=(
  "config.json:config.json:aca32ef8dacddfbe15dc12c0427a9153d5c2b0f4"
  "1_Pooling/config.json:pooling.json:70ac42bce1699d89f19c011133cf97dfada83127"
  "2_Dense/config.json:dense1.json:be375637bcca11d03dbf71bf83914fd48e8c55ee"
  "3_Dense/config.json:dense2.json:732de4b90bee82e9050fd5467c4aa5e9d088d004"
  "tokenizer.json:tokenizer.json:-"
  "2_Dense/model.safetensors:dense1.safetensors:-"
  "3_Dense/model.safetensors:dense2.safetensors:-"
  "model.safetensors:model.safetensors:-"
)

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[[ "$rev" =~ ^[0-9a-f]{40}$ ]] || die "ARC_GEMMA_REVISION must be a 40-hex-digit commit SHA"
[[ -n "${HF_TOKEN:-}" ]] || die "set HF_TOKEN to a Hugging Face read token (the repo is gated)"

if command -v sha256sum >/dev/null 2>&1; then sha() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
else die "need sha256sum or shasum"; fi
if command -v sha1sum >/dev/null 2>&1; then sha1() { sha1sum | cut -d' ' -f1; }
else sha1() { shasum -a 1 | cut -d' ' -f1; }; fi

blob_id() { # git blob id of file $1 (sha1 of "blob <size>\0<bytes>")
  local size
  size="$(wc -c <"$1" | tr -d ' ')"
  { printf 'blob %s\0' "$size"; cat "$1"; } | sha1
}

pinned() { # digest pinned for local file name $1, lowercased, or empty
  awk -v f="$1" '!/^#/ && NF == 2 { n = $2; sub(/^\*/, "", n); if (n == f) print tolower($1) }' "$sums"
}

fetch() { # url, output file; the token goes to curl on stdin, never argv
  # `-H`-style headers from a config are not sent to another host after a redirect (the LFS
  # CDN), and nothing curl prints contains the header.
  printf 'header = "Authorization: Bearer %s"\n' "$HF_TOKEN" |
    curl --config - --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL --retry 3 \
      -o "$2" "$1"
}

# Stage next to the destination (same filesystem, so the final mv is a rename).
mkdir -p "$(dirname "$dest")"
tmp="$(mktemp -d "${dest%/}.tmp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

for entry in "${files[@]}"; do
  IFS=: read -r remote name blob <<<"$entry"
  want="$(pinned "$name")"
  [[ "$want" =~ ^[0-9a-f]{64}$ ]] || die "no pinned SHA-256 for ${name} in ${sums}"
  say "Downloading ${remote} -> ${name}"
  fetch "https://huggingface.co/${repo}/resolve/${rev}/${remote}" "${tmp}/${name}" ||
    die "download failed: ${remote} (an HTTP 401/403 means the token or the Gemma terms)"
  if [[ "$blob" != - ]]; then
    got_blob="$(blob_id "${tmp}/${name}")"
    [[ "$got_blob" == "$blob" ]] || die "git blob id mismatch for ${name}: expected ${blob}, got ${got_blob}"
  fi
  got="$(sha "${tmp}/${name}")"
  [[ "$want" == "$got" ]] || die "checksum mismatch for ${name}: expected ${want}, got ${got}"
done

mkdir -p "$dest"
for entry in "${files[@]}"; do
  IFS=: read -r _ name _ <<<"$entry"
  mv -f "${tmp}/${name}" "${dest}/${name}"
done
say "OK: ${dest} verified against ${sums} (revision ${rev})"
