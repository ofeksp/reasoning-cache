"""Writes the EmbeddingGemma v1 reference fixture for arc-embed (spec M5/01 A17, D33 notes, D59).

Run once, by hand, in an isolated virtualenv outside the repo's build (never in CI, never by a
gate). It needs the gated weights, so HF_TOKEN must be set (read from the environment only;
never printed or written):

    uv venv --python 3.12 /tmp/emb-ref
    VIRTUAL_ENV=/tmp/emb-ref uv pip install --require-hashes \
        -r scripts/embedding-reference/requirements.txt
    HF_TOKEN=... /tmp/emb-ref/bin/python -I scripts/embedding-reference/make_fixture.py \
        --cache /tmp/emb-ref-cache --out crates/arc-embed/tests/fixtures/embeddinggemma

It downloads google/embeddinggemma-300m at the pinned revision into --cache, checks every file
the Rust backend reads against config/embeddinggemma-300m.sha256, and runs the model card's
sentence-transformers pipeline in float32 on the CPU. Outputs (in --out):

- reference.json: versions, prompt, and per text: the text, its token ids (prompt included,
  special tokens added by Hugging Face `tokenizers`) and whether it holds a literal special-token
  string (D21: the Rust tokenizer encodes those as plain text, so their ids differ by design).
- reference.tensors: a safetensors-format file (named so the repo's `*.safetensors` ignore rule
  does not apply) with `vectors` [N, 768] (the pipeline's normalised output), `matryoshka_<d>`
  [N, d] for d in 512/256/128 (the 768-d output truncated to d, then L2-normalised), and for the
  few texts listed in `traced`, `hidden_<i>` [layers + 2, tokens, 768]: the scaled token
  embeddings, each decoder layer's output, then the final norm's output.
"""

import argparse
import hashlib
import json
import os
import pathlib
import sys

REPO = "google/embeddinggemma-300m"
REVISION = "57c266a740f537b4dc058e1b0cda161fd15afa75"
PROMPT = "task: sentence similarity | query: "
# Repo path of each file the Rust backend reads, by its local name in the pin file.
LOCAL_NAMES = {
    "config.json": "config.json",
    "model.safetensors": "model.safetensors",
    "tokenizer.json": "tokenizer.json",
    "pooling.json": "1_Pooling/config.json",
    "dense1.json": "2_Dense/config.json",
    "dense1.safetensors": "2_Dense/model.safetensors",
    "dense2.json": "3_Dense/config.json",
    "dense2.safetensors": "3_Dense/model.safetensors",
}
TRACED = 3  # per-layer hidden states for the first three (short) texts only


def texts():
    """About 200 deterministic texts: short, medium, long (> 512 tokens), literal specials."""
    short = [
        "Natalia sold clips to 48 of her friends in April.",
        "How many clips did Natalia sell altogether in April and May?",
        "The quick brown fox jumps over the lazy dog.",
    ]
    subjects = ["A farmer", "The teacher", "My sister", "A train", "The bakery", "Our team",
                "A student", "The museum", "An engineer", "The river"]
    actions = ["buys 12 apples and gives away 5", "travels 60 miles in 2 hours",
               "sells 30 cakes every morning", "scores 3 goals in the final match",
               "reads 25 pages each night", "opens at nine and closes at five",
               "repairs a bridge over the weekend", "floods after a week of heavy rain",
               "saves 15 dollars every week", "plants 40 trees along the road"]
    for i, s in enumerate(subjects):
        for j, a in enumerate(actions):
            if (i + j) % 2 == 0:
                short.append(f"{s} {a}.")
    questions = ["What is the capital of France?", "Which planet is known as the Red Planet?",
                 "How do I convert Celsius to Fahrenheit?", "Why is the sky blue?",
                 "What is the area of a circle with radius 3?", "Who wrote Pride and Prejudice?",
                 "How many minutes are in a day?", "What does a mitochondrion do?",
                 "How long does it take light to reach Earth from the Sun?",
                 "What is 15 percent of 240?"]
    short += questions
    short += [q.lower().rstrip("?") for q in questions]
    short += ["日本語のテキストを埋め込みます。", "Emoji test 😀🚀👍🏽 and flags 🇮🇱",
              "Ceci est une phrase en français.", "Das ist ein deutscher Satz.", "", " ", "x"]
    medium = []
    for i in range(30):
        s, a = subjects[i % 10], actions[(3 * i + 1) % 10]
        q = questions[(7 * i) % 10]
        medium.append(f"{s} {a}. Later that day, {s.lower()} wonders: {q} "
                      f"The answer depends on how you count, and on {i + 2} other details.")
    paragraph = (" ".join(f"{subjects[k % 10]} {actions[(k * 3) % 10]}." for k in range(12))
                 + " ")
    long = []
    for i in range(20):
        reps = 6 + 2 * i  # roughly 700 to 2000 tokens with the prompt
        body = paragraph * reps
        long.append(f"Document {i}: {questions[i % 10]} " + body[: 1200 * (i + 3)])
    specials = ["<bos>", "<eos>", "a <eos> b", "<bos> hello <eos>", "<pad><pad>",
                "The tag <eos> ends a sequence.", "<start_of_turn>user", "x<bos>y",
                "<eos><eos><eos>", "Use <bos> and <eos> literally."]
    all_texts = short + medium + long + specials
    return all_texts, set(specials)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cache", required=True, help="download directory, outside the repo")
    ap.add_argument("--out", required=True)
    ap.add_argument("--pins", default="config/embeddinggemma-300m.sha256")
    args = ap.parse_args()
    if not os.environ.get("HF_TOKEN"):
        sys.exit("set HF_TOKEN (read token for the gated repo)")

    import numpy as np
    import safetensors.numpy
    import sentence_transformers
    import torch
    import transformers
    from huggingface_hub import snapshot_download

    torch.set_num_threads(max(1, os.cpu_count() or 1))
    path = pathlib.Path(snapshot_download(REPO, revision=REVISION, cache_dir=args.cache))
    pins = {}
    for line in pathlib.Path(args.pins).read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            digest, name = line.split()
            pins[name] = digest.lower()
    for local, remote in LOCAL_NAMES.items():
        got = sha256(path / remote)
        if got != pins[local]:
            sys.exit(f"{remote}: sha256 {got} does not match the pin for {local}")

    model = sentence_transformers.SentenceTransformer(str(path), device="cpu")
    model = model.to(torch.float32).eval()
    all_texts, specials = texts()
    prompted = [PROMPT + t for t in all_texts]
    tok = model.tokenizer
    enc = tok(prompted, add_special_tokens=True, truncation=True,
              max_length=model.max_seq_length)
    with torch.no_grad():
        vectors = model.encode(all_texts, prompt=PROMPT, batch_size=8, convert_to_numpy=True,
                               normalize_embeddings=True, show_progress_bar=False)
        raw = model.encode(all_texts, prompt=PROMPT, batch_size=8, convert_to_numpy=True,
                           normalize_embeddings=False, show_progress_bar=False)
    tensors = {"vectors": np.ascontiguousarray(vectors.astype(np.float32))}
    for d in (512, 256, 128):
        cut = raw[:, :d].astype(np.float64)
        cut /= np.linalg.norm(cut, axis=1, keepdims=True)
        tensors[f"matryoshka_{d}"] = np.ascontiguousarray(cut.astype(np.float32))

    # Per-layer states of the first few texts, one at a time (no padding), via hooks.
    encoder = model[0].auto_model
    for i in range(TRACED):
        states = []
        hooks = [encoder.embed_tokens.register_forward_hook(
            lambda m, a, out: states.append(out[0].detach().clone()))]
        for layer in encoder.layers:
            hooks.append(layer.register_forward_hook(
                lambda m, a, out: states.append(
                    (out[0] if isinstance(out, tuple) else out)[0].detach().clone())))
        hooks.append(encoder.norm.register_forward_hook(
            lambda m, a, out: states.append(out[0].detach().clone())))
        ids = torch.tensor([enc["input_ids"][i]])
        with torch.no_grad():
            encoder(input_ids=ids, attention_mask=torch.ones_like(ids))
        for h in hooks:
            h.remove()
        tensors[f"hidden_{i}"] = np.ascontiguousarray(
            torch.stack(states).numpy().astype(np.float32))

    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    safetensors.numpy.save_file(tensors, str(out / "reference.tensors"))
    meta = {
        "model": REPO,
        "revision": REVISION,
        "prompt": PROMPT,
        "versions": {
            "python": sys.version.split()[0],
            "torch": torch.__version__,
            "transformers": transformers.__version__,
            "sentence_transformers": sentence_transformers.__version__,
        },
        "dtype": "float32",
        "device": "cpu",
        "max_seq_length": model.max_seq_length,
        "traced": list(range(TRACED)),
        "texts": [
            {"text": t, "ids": list(enc["input_ids"][k]), "literal_special": t in specials}
            for k, t in enumerate(all_texts)
        ],
    }
    (out / "reference.json").write_text(json.dumps(meta, ensure_ascii=False, indent=1) + "\n")
    print(f"wrote {len(all_texts)} texts to {out}")


if __name__ == "__main__":
    main()
