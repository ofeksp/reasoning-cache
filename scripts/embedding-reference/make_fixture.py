"""Writes the EmbeddingGemma v1 reference fixture for arc-embed (spec M5/01 A17, D33 notes, D59).

Run once, by hand, in an isolated virtualenv outside the repo's build (never in CI, never by a
gate). It downloads nothing and needs no token: it reads the eight files that
`scripts/fetch-model.sh` already downloaded and verified into `models/embeddinggemma-300m/`, and
re-checks each against `config/embeddinggemma-300m.sha256` before using it.

    uv venv --python 3.12 /tmp/emb-ref
    VIRTUAL_ENV=/tmp/emb-ref uv pip install --require-hashes \
        -r scripts/embedding-reference/requirements.txt
    /tmp/emb-ref/bin/python -I scripts/embedding-reference/make_fixture.py \
        --model-dir models/embeddinggemma-300m --out crates/arc-embed/tests/fixtures/embeddinggemma

The pipeline is the model card's, in float32 on the CPU, built from its parts so that nothing is
fetched: Hugging Face `tokenizers` on `tokenizer.json` with `encode_special_tokens = True` (literal
`<bos>`/`<eos>`/`<pad>` in the text stay plain text, as D21 requires of the Rust tokenizer, so the
ids are comparable for every text), transformers' `Gemma3TextModel` (eager attention) on
`config.json` + `model.safetensors`, then sentence-transformers' `Pooling`, two `Dense` and
`Normalize` modules configured from `pooling.json`, `dense*.json` and loaded from
`dense*.safetensors`. Each text runs alone (no padding).

`--tiny` runs the same pipeline on the tiny test model that
`cargo test -p arc-embed --features gemma -- --ignored write_tiny_model` writes (pins from its
`pins.sha256`), with every layer traced, for the offline cross-check `tiny-reference.json`.

Outputs (in --out), every file under 1 MB (the repo's large-file hook):
- reference.json: versions, prompt, and per text: text, token ids, `literal_special`.
- reference-<name>.<k>.tensors: safetensors-format chunks (split along the first axis; named so the
  `*.safetensors` ignore rule does not apply) of: `vectors` [N, 768] (normalised output),
  `matryoshka_<d>` [N, d] (768-d output truncated to d, then L2-normalised), `trace_<i>`
  [layers + 2, tokens, 768] for the short texts in `traced` (scaled embeddings, each decoder layer's
  output, final norm), and `long_layer0` [tokens, 768], layer 0's output for the text `long_traced`
  (longer than the 257-token bidirectional window, so the window boundary is inside it).
"""

import argparse
import hashlib
import json
import os
import pathlib
import sys

PROMPT = "task: sentence similarity | query: "
REVISION = "57c266a740f537b4dc058e1b0cda161fd15afa75"
CHUNK_BYTES = 900_000  # each output file stays under the 1 MB large-file hook


def texts():
    """About 200 deterministic texts: short, math (digits, newlines, LaTeX), medium, long, specials."""
    short = [
        "x",
        "2 + 3 = 5",
        "The quick brown fox jumps over the lazy dog.",
        "Natalia sold clips to 48 of her friends in April.",
        "How many clips did Natalia sell altogether in April and May?",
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
              "Ceci est une phrase en français.", "Das ist ein deutscher Satz.", "", " ",
              "tabs\tand  double  spaces", "trailing newline\n", "1234567890 0.5 -17 3,141,592"]
    math = []
    names = ["Janet", "Tom", "Aisha", "Wei", "Carlos", "Priya", "Liam", "Fatima", "Noah", "Yuki"]
    for i in range(50):
        n = names[i % 10]
        a, b, c = 3 + 7 * i, 2 + (i % 9), 5 + 11 * (i % 7)
        if i % 5 == 0:
            math.append(f"{n} has {a} marbles. She gives {b} to each of {c % 6 + 2} friends.\n"
                        f"How many marbles does {n} have left?")
        elif i % 5 == 1:
            math.append(f"Solve for $x$: ${b}x + {a} = {c}$.\nAnswer: $x = \\frac{{{c - a}}}{{{b}}}$")
        elif i % 5 == 2:
            math.append(f"A rectangle is {a} cm long and {b} cm wide.\n\n"
                        f"Its area is ${a} \\times {b} = {a * b}$ cm$^2$.")
        elif i % 5 == 3:
            math.append(f"Compute $\\sum_{{k=1}}^{{{b}}} k^2$ and $\\sqrt{{{a * a}}}$.\n"
                        f"#### {b * (b + 1) * (2 * b + 1) // 6 + a}")
        else:
            math.append(f"{n} earns ${a}.50 per hour and works {b} hours a day for {c} days.\n"
                        f"Step 1: {a}.5 * {b} = {a * b + b / 2}\nStep 2: multiply by {c}.")
    medium = []
    for i in range(30):
        s, a = subjects[i % 10], actions[(3 * i + 1) % 10]
        q = questions[(7 * i) % 10]
        medium.append(f"{s} {a}. Later that day, {s.lower()} wonders: {q} "
                      f"The answer depends on how you count, and on {i + 2} other details.")
    paragraph = (" ".join(f"{subjects[k % 10]} {actions[(k * 3) % 10]}." for k in range(12))
                 + "\n")
    long = [("Window check: " + paragraph * 4)[:1500]]  # about 330 tokens: the traced long text
    for i in range(20):
        body = paragraph * (6 + 2 * i)
        long.append(f"Document {i}: {questions[i % 10]}\n" + body[: 1200 * (i + 3)])
    specials = ["<bos>", "<eos>", "a <eos> b", "<bos> hello <eos>", "<pad><pad>",
                "The tag <eos> ends a sequence.", "<start_of_turn>user", "x<bos>y",
                "<eos><eos><eos>", "Use <bos> and <eos> literally.", "a <unk> b",
                "<end_of_turn>\nmodel"]
    return short + math + medium + long + specials, set(specials)


def tiny_texts():
    """Texts in the tiny tokenizer's vocabulary (a, b, ab, é), longer than its 3-token window,
    and texts with literal special or added tokens (D21: plain text on both sides)."""
    # `<eos>a` and `b<pad>a`: the `>a` merge spans the literal token's end, so cutting the text at
    # the literal (as kitoken does by default) would change the ids.
    specials = ["<eos>ab", "x<bos>y", "<start_of_turn>user hi", "a <unused> b", "<pad>",
                "<eos>a", "b<pad>a"]
    return ["a b ab a b a ab b a a b é", "b a", "ab ab a é b a", "a"] + specials, set(specials)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verify(model_dir, pins_path):
    pins = {}
    for line in pathlib.Path(pins_path).read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            digest, name = line.split()
            if name in pins:
                sys.exit(f"duplicate pin for {name}")
            pins[name] = digest.lower()
    names = ["config.json", "model.safetensors", "tokenizer.json", "pooling.json",
             "dense1.json", "dense1.safetensors", "dense2.json", "dense2.safetensors"]
    for name in names:
        got = sha256(model_dir / name)
        if got != pins.get(name):
            sys.exit(f"{name}: sha256 {got} does not match its pin")


def pipeline(model_dir, max_tokens):
    import safetensors.torch
    import tokenizers
    import torch
    from sentence_transformers.sentence_transformer import modules as models
    from transformers import Gemma3TextModel

    tok = tokenizers.Tokenizer.from_file(str(model_dir / "tokenizer.json"))
    tok.encode_special_tokens = True  # D21: literal special-token strings are plain text
    tok.no_padding()
    tok.enable_truncation(max_length=max_tokens)
    encoder, info = Gemma3TextModel.from_pretrained(
        str(model_dir), dtype=torch.float32, attn_implementation="eager",
        local_files_only=True, output_loading_info=True)
    if any(info.get(k) for k in ("missing_keys", "unexpected_keys", "mismatched_keys")):
        sys.exit(f"weights do not match the encoder: {info}")
    encoder.eval()
    pool_cfg = json.loads((model_dir / "pooling.json").read_text())
    if not (pool_cfg["pooling_mode_mean_tokens"] and pool_cfg["include_prompt"]):
        sys.exit("expected mean pooling with the prompt included")
    pooling = models.Pooling(pool_cfg["word_embedding_dimension"], pooling_mode="mean",
                             include_prompt=True)
    dense = []
    for i in (1, 2):
        cfg = json.loads((model_dir / f"dense{i}.json").read_text())
        if cfg["bias"] or cfg["activation_function"] != "torch.nn.modules.linear.Identity":
            sys.exit(f"dense{i}: expected no bias and the identity activation")
        layer = models.Dense(cfg["in_features"], cfg["out_features"], bias=False,
                             activation_function=torch.nn.Identity())
        state = safetensors.torch.load_file(str(model_dir / f"dense{i}.safetensors"))
        layer.load_state_dict(state, strict=True)
        dense.append(layer.eval())
    normalize = models.Normalize()

    def run(ids, trace=False):
        states = []
        hooks = []
        if trace:
            hooks.append(encoder.embed_tokens.register_forward_hook(
                lambda m, a, out: states.append(out[0].detach().clone())))
            for layer in encoder.layers:
                hooks.append(layer.register_forward_hook(
                    lambda m, a, out: states.append(
                        (out[0] if isinstance(out, tuple) else out)[0].detach().clone())))
            hooks.append(encoder.norm.register_forward_hook(
                lambda m, a, out: states.append(out[0].detach().clone())))
        input_ids = torch.tensor([ids])
        mask = torch.ones_like(input_ids)
        with torch.no_grad():
            hidden = encoder(input_ids=input_ids, attention_mask=mask).last_hidden_state
            features = {"input_ids": input_ids, "token_embeddings": hidden,
                        "attention_mask": mask}
            features = pooling(features)
            for layer in dense:
                features = layer(features)
            raw = features["sentence_embedding"][0].clone()
            unit = normalize(features)["sentence_embedding"][0]
        for h in hooks:
            h.remove()
        return raw, unit, states

    return tok, run


def save_chunked(out, name, array):
    import numpy as np
    import safetensors.numpy

    array = np.ascontiguousarray(array.astype(np.float32))
    row_bytes = max(1, array[0].nbytes) if array.shape[0] else 1
    rows = max(1, CHUNK_BYTES // row_bytes)
    parts = 0
    for k, start in enumerate(range(0, max(array.shape[0], 1), rows)):
        chunk = np.ascontiguousarray(array[start:start + rows])
        safetensors.numpy.save_file({name: chunk}, str(out / f"reference-{name}.{k}.tensors"))
        parts += 1
    return parts


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model-dir", required=True, type=pathlib.Path)
    ap.add_argument("--out", required=True, type=pathlib.Path)
    ap.add_argument("--pins", default=None)
    ap.add_argument("--tiny", action="store_true", help="tiny test model, offline cross-check")
    args = ap.parse_args()

    import numpy as np
    import sentence_transformers
    import tokenizers
    import torch
    import transformers

    torch.manual_seed(0)
    torch.set_num_threads(max(1, os.cpu_count() or 1))
    pins = args.pins or (args.model_dir / "pins.sha256" if args.tiny
                         else "config/embeddinggemma-300m.sha256")
    verify(args.model_dir, pins)
    cfg = json.loads((args.model_dir / "config.json").read_text())
    max_tokens = cfg["max_position_embeddings"]
    tok, run = pipeline(args.model_dir, max_tokens)
    prompt = "" if args.tiny else PROMPT
    all_texts, specials = tiny_texts() if args.tiny else texts()
    ids = [tok.encode(prompt + t, add_special_tokens=True).ids for t in all_texts]
    if args.tiny:
        traced = list(range(len(all_texts)))
        long_traced = None
    else:
        lengths = [len(i) for i in ids]
        traced = sorted(range(len(ids)), key=lambda k: (lengths[k], k))[:2]
        long_traced = min((k for k in range(len(ids)) if lengths[k] > 300),
                          key=lambda k: abs(lengths[k] - 360))
    raw, unit, tensors = [], [], {}
    for k, row in enumerate(ids):
        r, u, states = run(row, trace=k in traced or k == long_traced)
        raw.append(r.numpy().astype(np.float64))
        unit.append(u.numpy())
        if k in traced:
            tensors[f"trace_{k}"] = torch.stack(states).numpy()
        if k == long_traced:
            tensors["long_layer0"] = states[1].numpy()
    raw, unit = np.stack(raw), np.stack(unit)

    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    meta = {
        "model": "tiny test model" if args.tiny else "google/embeddinggemma-300m",
        "revision": None if args.tiny else REVISION,
        "prompt": prompt,
        "versions": {
            "python": sys.version.split()[0], "torch": torch.__version__,
            "transformers": transformers.__version__,
            "sentence_transformers": sentence_transformers.__version__,
            "tokenizers": tokenizers.__version__,
        },
        "dtype": "float32", "device": "cpu", "attention": "eager",
        "encode_special_tokens": True, "max_tokens": max_tokens,
        "traced": traced, "long_traced": long_traced,
        "texts": [{"text": t, "ids": ids[k], "literal_special": t in specials}
                  for k, t in enumerate(all_texts)],
    }
    if args.tiny:
        # Small enough to keep in one JSON file; the pins tie it to the tiny model's bytes.
        meta["pins"] = pathlib.Path(pins).read_text()
        meta["vectors"] = unit.tolist()
        meta["traces"] = {str(k): tensors[f"trace_{k}"].tolist() for k in traced}
        (out / "tiny-reference.json").write_text(json.dumps(meta, indent=1) + "\n")
        print(f"wrote {len(all_texts)} tiny texts to {out}")
        return
    parts = {"vectors": save_chunked(out, "vectors", unit)}
    for d in (512, 256, 128):
        cut = raw[:, :d] / np.linalg.norm(raw[:, :d], axis=1, keepdims=True)
        parts[f"matryoshka_{d}"] = save_chunked(out, f"matryoshka_{d}", cut)
    for name, array in tensors.items():
        parts[name] = save_chunked(out, name, array)
    meta["parts"] = parts
    (out / "reference.json").write_text(json.dumps(meta, ensure_ascii=False, indent=1) + "\n")
    print(f"wrote {len(all_texts)} texts to {out}")


if __name__ == "__main__":
    main()
