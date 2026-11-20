#!/usr/bin/env bash
# Downloads the EmbeddingGemma 2 ONNX export + tokenizer.json into
# models/embeddinggemma-2/ (gitignored) over HTTPS and verifies each file against the
# pinned SHA-256 digests in config/embeddinggemma-2.sha256 (D3, D21).
#
# The arc library never downloads anything; this script is the only fetch path.
# Files are downloaded into a fresh temporary directory, verified there, and only
# then moved into place, so a failed or tampered download never reaches models/.
#
# Environment:
#   (tokenizer.json always comes from google/embeddinggemma-2 at a pinned commit.)
#   ARC_GEMMA_REPO      Hugging Face repo with the ONNX export, `owner/name`.
#                       Default (UNVERIFIED, check it exists before first use):
#                       onnx-community/embeddinggemma-2-ONNX
#   ARC_GEMMA_REVISION  40-hex-digit commit SHA to download. Required unless
#                       ARC_ALLOW_UNPINNED=1 (then defaults to "main").
#   ARC_GEMMA_DIR       Destination (default models/embeddinggemma-2)
#   HF_TOKEN            Optional Hugging Face token for gated repos. Passed to curl on
#                       stdin, never on the command line; never written or printed.
#   ARC_ALLOW_UNPINNED  Set to 1 to allow an unpinned revision and to keep files whose
#                       digest is not pinned yet, printing their digests for pinning.
#
# Usage: scripts/fetch-model.sh
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

allow_unpinned="${ARC_ALLOW_UNPINNED:-}"
repo="${ARC_GEMMA_REPO:-onnx-community/embeddinggemma-2-ONNX}"
dest="${ARC_GEMMA_DIR:-models/embeddinggemma-2}"
sums="config/embeddinggemma-2.sha256"

# The tokenizer comes from the official repo at a pinned commit (verified against the
# reference `tokenizers`, PR #14); the ONNX export from ARC_GEMMA_REPO.
tok_repo="google/embeddinggemma-2"
tok_rev="f9972ac22e696a105c482202646979e33e4b5a1e"

# source:remote path:local file name. model.onnx_data is optional unless it is pinned.
files=("onnx:onnx/model.onnx:model.onnx" "onnx:onnx/model.onnx_data:model.onnx_data" "tok:tokenizer.json:tokenizer.json")

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[[ "$repo" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || die "ARC_GEMMA_REPO must look like owner/name"
for part in "${repo%%/*}" "${repo#*/}"; do
  [[ "$part" =~ ^\.+$ ]] && die "ARC_GEMMA_REPO must not have a '.' or '..' component"
done
if [[ -n "${ARC_GEMMA_REVISION:-}" ]]; then
  rev="$ARC_GEMMA_REVISION"
elif [[ "$allow_unpinned" == 1 ]]; then
  rev=main
else
  die "set ARC_GEMMA_REVISION to the 40-hex-digit commit SHA to download"
fi
if [[ ! "$rev" =~ ^[0-9a-f]{40}$ ]]; then
  [[ "$allow_unpinned" == 1 ]] || die "ARC_GEMMA_REVISION must be a 40-hex-digit commit SHA"
  say "WARNING: revision '${rev}' is not a pinned commit"
fi

if command -v sha256sum >/dev/null 2>&1; then sha() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
else die "need sha256sum or shasum"; fi

pinned() { # digest pinned for local file name $1, lowercased, or empty
  awk -v f="$1" '!/^#/ && NF == 2 { n = $2; sub(/^\*/, "", n); if (n == f) print tolower($1) }' "$sums"
}

fetch() { # url, output file; HF_TOKEN goes to curl on stdin, not argv
  if [[ -n "${HF_TOKEN:-}" ]]; then
    printf 'header = "Authorization: Bearer %s"\n' "$HF_TOKEN" |
      curl --config - --proto '=https' --tlsv1.2 -fL --retry 3 -o "$2" "$1"
  else
    curl --proto '=https' --tlsv1.2 -fL --retry 3 -o "$2" "$1"
  fi
}

# Stage next to the destination (same filesystem, so the final mv is a rename).
mkdir -p "$(dirname "$dest")"
tmp="$(mktemp -d "${dest%/}.tmp.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

unpinned=0
fetched=()
for entry in "${files[@]}"; do
  IFS=: read -r source remote name <<<"$entry"
  if [[ "$source" == tok ]]; then base="${tok_repo}/resolve/${tok_rev}"; else base="${repo}/resolve/${rev}"; fi
  want="$(pinned "$name")"
  say "Downloading ${remote}"
  if ! fetch "https://huggingface.co/${base}/${remote}" "${tmp}/${name}"; then
    if [[ "$name" == model.onnx_data && ! "$want" =~ ^[0-9a-f]{64}$ ]]; then
      say "no ${remote} in ${repo} (weights inline)"; rm -f "${tmp}/${name}"; continue
    fi
    die "download failed: ${remote}"
  fi
  got="$(sha "${tmp}/${name}")"
  if [[ "$want" =~ ^[0-9a-f]{64}$ ]]; then
    [[ "$want" == "$got" ]] || die "checksum mismatch for ${name}: expected ${want}, got ${got}"
  elif [[ "$allow_unpinned" == 1 ]]; then
    unpinned=1
    printf '%s  %s\n' "$got" "$name"
  else
    die "no pinned SHA-256 for ${name} in ${sums} (placeholder). See the instructions in that file."
  fi
  fetched+=("$name")
done

mkdir -p "$dest"
for name in "${fetched[@]}"; do mv -f "${tmp}/${name}" "${dest}/${name}"; done

if [[ "$unpinned" == 1 ]]; then
  say "UNPINNED: verify the digests printed above against Hugging Face and paste them into ${sums}"
else
  say "OK: ${dest} verified against ${sums} (revision ${rev})"
fi
