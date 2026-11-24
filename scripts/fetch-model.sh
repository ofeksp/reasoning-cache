#!/usr/bin/env bash
# Never trace this script: HF_TOKEN must not reach an xtrace (inherited `bash -x`, SHELLOPTS).
set +x
# Downloads EmbeddingGemma v1 (google/embeddinggemma-300m) into models/embeddinggemma-300m/
# (gitignored) over HTTPS and verifies every file against the pinned SHA-256 digests in
# config/embeddinggemma-300m.sha256 (D33, D59).
#
# The arc library never downloads anything; this script is the only fetch path. Files are
# downloaded into a fresh temporary directory next to the destination, each capped at its known
# size during the transfer, verified there (size, git blob id for the small files, SHA-256), and
# only then moved into place, so a failed, oversized or tampered download never reaches models/.
# The destination is flat: each repo file is stored under a fixed local name. An existing entry
# under one of those names that is a symlink or not a regular file is refused (before and after
# the download), so publishing never writes through a link.
#
# Environment:
#   HF_TOKEN            Hugging Face read token (the repo is gated under the Gemma Terms of
#                       Use; letters, digits, `_` and `-` only). Passed to curl on stdin, never
#                       on the command line; never written, logged or printed.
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

# remote path : local name : size in bytes : git blob id the Hub lists for the pinned revision
# ("-" for LFS files, whose pinned SHA-256 is their LFS digest).
files=(
  "config.json:config.json:1488:aca32ef8dacddfbe15dc12c0427a9153d5c2b0f4"
  "1_Pooling/config.json:pooling.json:312:70ac42bce1699d89f19c011133cf97dfada83127"
  "2_Dense/config.json:dense1.json:134:be375637bcca11d03dbf71bf83914fd48e8c55ee"
  "3_Dense/config.json:dense2.json:134:732de4b90bee82e9050fd5467c4aa5e9d088d004"
  "tokenizer.json:tokenizer.json:33385008:-"
  "2_Dense/model.safetensors:dense1.safetensors:9437272:-"
  "3_Dense/model.safetensors:dense2.safetensors:9437272:-"
  "model.safetensors:model.safetensors:1211486072:-"
)

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[[ "$rev" =~ ^[0-9a-f]{40}$ ]] || die "ARC_GEMMA_REVISION must be a 40-hex-digit commit SHA"
[[ -n "${HF_TOKEN:-}" ]] || die "set HF_TOKEN to a Hugging Face read token (the repo is gated)"
# The token goes into a curl config line: allow only characters that cannot change its syntax.
[[ "$HF_TOKEN" =~ ^[A-Za-z0-9_-]+$ ]] ||
  die "HF_TOKEN may contain only letters, digits, '_' and '-' (value not shown)"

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

check_dest() { # refuse a destination that would make publishing write through a link
  if [[ -L "$dest" || ( -e "$dest" && ! -d "$dest" ) ]]; then
    die "${dest} is a symlink or not a directory"
  fi
  local entry name
  for entry in "${files[@]}"; do
    IFS=: read -r _ name _ _ <<<"$entry"
    if [[ -L "${dest}/${name}" ]]; then die "${dest}/${name} is a symlink; remove it first"; fi
    if [[ -e "${dest}/${name}" && ! -f "${dest}/${name}" ]]; then
      die "${dest}/${name} is not a regular file; remove it first"
    fi
  done
}

fetch() { # url, output file, size: the token goes to curl on stdin, never argv
  # `-q` (first) ignores any curlrc, so no user config can add a trace of the request. curl does
  # not forward the Authorization header to another host on a redirect (the LFS CDN). The body
  # is cut at size + 1 bytes even without a Content-Length, then checked for the exact size.
  # No `--retry`: curl writing to a pipe cannot rewind, so a retried transfer would append a
  # second copy of the bytes. Retries are whole new attempts instead, each into a truncated file.
  local attempt
  for attempt in 1 2 3; do
    if printf 'header = "Authorization: Bearer %s"\n' "$HF_TOKEN" |
      curl -q --config - --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
        --max-filesize "$3" "$1" | head -c "$(($3 + 1))" >"$2"; then
      return 0
    fi
    [[ $attempt == 3 ]] || say "retrying (attempt $((attempt + 1)) of 3)"
  done
  return 1
}

check_dest
# Stage next to the destination (same filesystem, so the final mv is a rename).
mkdir -p "$(dirname "$dest")"
tmp="$(mktemp -d "${dest%/}.tmp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

for entry in "${files[@]}"; do
  IFS=: read -r remote name size blob <<<"$entry"
  want="$(pinned "$name")"
  [[ "$want" =~ ^[0-9a-f]{64}$ ]] || die "no single pinned SHA-256 for ${name} in ${sums}"
  say "Downloading ${remote} -> ${name}"
  fetch "https://huggingface.co/${repo}/resolve/${rev}/${remote}" "${tmp}/${name}" "$size" ||
    die "download failed: ${remote} (an HTTP 401/403 means the token or the Gemma terms; or over ${size} bytes)"
  got_size="$(wc -c <"${tmp}/${name}" | tr -d ' ')"
  [[ "$got_size" == "$size" ]] || die "size mismatch for ${name}: expected ${size}, got ${got_size}"
  if [[ "$blob" != - ]]; then
    got_blob="$(blob_id "${tmp}/${name}")"
    [[ "$got_blob" == "$blob" ]] || die "git blob id mismatch for ${name}: expected ${blob}, got ${got_blob}"
  fi
  got="$(sha "${tmp}/${name}")"
  [[ "$want" == "$got" ]] || die "checksum mismatch for ${name}: expected ${want}, got ${got}"
done

mkdir -p "$dest"
check_dest
for entry in "${files[@]}"; do
  IFS=: read -r _ name _ _ <<<"$entry"
  mv -f "${tmp}/${name}" "${dest}/${name}" || die "could not move ${name} into ${dest}"
done
say "OK: ${dest} verified against ${sums} (revision ${rev})"
