#!/usr/bin/env bash
# Downloads the EmbeddingGemma 2 ONNX export + tokenizer.json into
# models/embeddinggemma-2/ (gitignored) over HTTPS and verifies each file against the
# pinned SHA-256 digests in config/embeddinggemma-2.sha256 (D3, D21).
#
# The arc library never downloads anything; this script is the only fetch path.
#
# Environment:
#   ARC_GEMMA_REPO      Hugging Face repo with the ONNX export.
#                       Default (UNVERIFIED, check it exists before first use):
#                       onnx-community/embeddinggemma-2-ONNX
#   ARC_GEMMA_REVISION  Commit SHA to download (pin it; default "main" is a placeholder)
#   ARC_GEMMA_DIR       Destination (default models/embeddinggemma-2)
#   HF_TOKEN            Optional Hugging Face token for gated repos. Read from the
#                       environment only; never written to disk or printed.
#   ARC_ALLOW_UNPINNED  Set to 1 to keep files whose digest is not pinned yet (the
#                       placeholder state) and print their digests for pinning.
#
# Usage: scripts/fetch-model.sh
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

repo="${ARC_GEMMA_REPO:-onnx-community/embeddinggemma-2-ONNX}"
rev="${ARC_GEMMA_REVISION:-main}"
dest="${ARC_GEMMA_DIR:-models/embeddinggemma-2}"
sums="config/embeddinggemma-2.sha256"

# Remote path -> local file name. model.onnx_data is optional (small exports inline it).
files=("onnx/model.onnx:model.onnx" "onnx/model.onnx_data:model.onnx_data" "tokenizer.json:tokenizer.json")

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

if command -v sha256sum >/dev/null 2>&1; then sha() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
else die "need sha256sum or shasum"; fi

pinned() { # digest pinned for local file name $1, or empty
  awk -v f="$1" '!/^#/ && NF == 2 { n = $2; sub(/^\*/, "", n); if (n == f) print $1 }' "$sums"
}

[[ "$rev" == main ]] && say "WARNING: ARC_GEMMA_REVISION is not pinned (using 'main')"
mkdir -p "$dest"
auth=()
[[ -n "${HF_TOKEN:-}" ]] && auth=(-H "Authorization: Bearer ${HF_TOKEN}")

unpinned=0
for entry in "${files[@]}"; do
  remote="${entry%%:*}"; name="${entry##*:}"
  url="https://huggingface.co/${repo}/resolve/${rev}/${remote}"
  part="${dest}/${name}.part"
  say "Downloading ${remote}"
  if ! curl --proto '=https' --tlsv1.2 -fL --retry 3 -o "$part" ${auth[@]+"${auth[@]}"} "$url"; then
    rm -f "$part"
    [[ "$name" == model.onnx_data ]] && { say "no ${remote} in ${repo} (weights inline)"; continue; }
    die "download failed: ${url}"
  fi
  got="$(sha "$part")"
  want="$(pinned "$name")"
  if [[ "$want" =~ ^[0-9a-fA-F]{64}$ ]]; then
    [[ "$(tr 'A-F' 'a-f' <<<"$want")" == "$got" ]] || { rm -f "$part"; die "checksum mismatch for ${name}: expected ${want}, got ${got}"; }
  elif [[ "${ARC_ALLOW_UNPINNED:-}" == 1 ]]; then
    unpinned=1
    printf '%s  %s\n' "$got" "$name"
  else
    rm -f "$part"
    die "no pinned SHA-256 for ${name} in ${sums} (placeholder). See the instructions in that file."
  fi
  mv -f "$part" "${dest}/${name}"
done

if [[ "$unpinned" == 1 ]]; then
  say "UNPINNED: verify the digests printed above against Hugging Face and paste them into ${sums}"
else
  say "OK: ${dest} verified against ${sums}"
fi
