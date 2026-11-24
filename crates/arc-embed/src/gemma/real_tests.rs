//! Real-weight tests (spec M5/01 A8, A10, A16, A17). All `#[ignore]`: they need the weights
//! that `scripts/fetch-model.sh` downloads (`ARC_GEMMA_DIR`, default
//! `models/embeddinggemma-300m` at the workspace root). Run with
//! `cargo test --release -p arc-embed --features gemma -- --ignored --nocapture real_`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use candle_core::{Device, Tensor};
use serde_json::Value;

use super::*;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn model_dir() -> PathBuf {
    std::env::var_os("ARC_GEMMA_DIR")
        .map_or_else(|| root().join("models/embeddinggemma-300m"), PathBuf::from)
}

/// The default config with the shipped pins.
fn pinned() -> GemmaConfig {
    GemmaConfig::default()
        .with_checksum_file(root().join("config/embeddinggemma-300m.sha256"))
        .unwrap()
}

/// One load of the real model per test process, shared by the tests (they print timings).
fn real() -> &'static GemmaEmbedder {
    static MODEL: OnceLock<GemmaEmbedder> = OnceLock::new();
    MODEL.get_or_init(|| {
        let start = Instant::now();
        let e = GemmaEmbedder::from_dir(model_dir(), pinned()).unwrap();
        println!("load: {:.2?}", start.elapsed());
        e
    })
}

fn cos(a: &Embedding, b: &Embedding) -> f32 {
    a.dot(b).unwrap()
}

/// A8: the model card's example, with its asymmetric prompts, from one load.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_model_card_parity() {
    let config = GemmaConfig {
        query_prefix: "task: search result | query: ".into(),
        document_prefix: "title: none | text: ".into(),
        ..pinned()
    };
    let start = Instant::now();
    let query = GemmaEmbedder::from_dir(model_dir(), config).unwrap();
    println!("load: {:.2?}", start.elapsed());
    let docs = query.with_purpose(EmbedPurpose::Document);
    assert!(docs.shares_weights_with(&query));
    let documents = [
        "Venus is often called Earth's twin because of its similar size and proximity.",
        "Mars, known for its reddish appearance, is often referred to as the Red Planet.",
        "Jupiter, the largest planet in our solar system, has a prominent red spot.",
        "Saturn, famous for its rings, is sometimes mistaken for the Red Planet.",
    ];
    let start = Instant::now();
    let q = query
        .embed_one("Which planet is known as the Red Planet?")
        .unwrap();
    let d = docs.embed(&documents).unwrap();
    let took = start.elapsed();
    let scores: Vec<f32> = d.iter().map(|v| cos(&q, v)).collect();
    let mut sorted = scores.clone();
    sorted.sort_by(|a, b| b.total_cmp(a));
    println!(
        "card scores {scores:?}, top-2 margin {:.4}, embed {took:.2?}",
        sorted[0] - sorted[1]
    );
    let want = [0.3011_f32, 0.6359, 0.4930, 0.4889];
    for (g, w) in scores.iter().zip(want) {
        assert!((g - w).abs() <= 2e-3, "{scores:?} vs {want:?}");
    }
    let order = |v: &[f32]| {
        let mut idx: Vec<usize> = (0..v.len()).collect();
        idx.sort_by(|&a, &b| v[b].total_cmp(&v[a]));
        idx
    };
    assert_eq!(order(&scores), order(&want));
}

/// Smoke: related sentences score highest.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_smoke_related_pair_scores_highest() {
    let e = real();
    let v = e
        .embed(&[
            "Natalia sold 48 clips in April and half as many in May.",
            "In May Natalia sold half as many clips as the 48 she sold in April.",
            "The orchestra tuned their instruments before the concert.",
        ])
        .unwrap();
    let (related, u0, u1) = (cos(&v[0], &v[1]), cos(&v[0], &v[2]), cos(&v[1], &v[2]));
    println!("related {related:.4}, unrelated {u0:.4} / {u1:.4}");
    assert!(related > u0 && related > u1);
}

/// A10 on the real model: batch/padding invariance and repeatability.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_batching_and_padding_do_not_change_results() {
    let e = real();
    let long = "The committee met again to review the budget for the new library. ".repeat(60);
    let texts = [
        "Short.",
        "A medium sentence about trains and timetables.",
        long.as_str(),
    ];
    let start = Instant::now();
    let batched = e.embed(&texts).unwrap();
    println!("batch of 3 (one ~800 tokens): {:.2?}", start.elapsed());
    for (t, b) in texts.iter().zip(&batched) {
        let alone = e.embed_one(t).unwrap();
        let c = cos(&alone, b);
        println!("alone vs batched: {c:.7}");
        assert!(c >= 0.999_99, "{c}");
    }
    assert_eq!(e.embed(&texts).unwrap(), batched);
}

/// The committed reference fixture (A17), made by `scripts/embedding-reference/make_fixture.py`
/// from the verified files in `models/` with literal special tokens kept as plain text (D21), so
/// ids and vectors are comparable for every text.
struct Fixture {
    meta: Value,
    tensors: HashMap<String, Tensor>,
}

fn fixture() -> Fixture {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embeddinggemma");
    let meta: Value =
        serde_json::from_slice(&std::fs::read(dir.join("reference.json")).unwrap()).unwrap();
    assert_eq!(
        meta["encode_special_tokens"], true,
        "the reference must follow D21"
    );
    let mut tensors = HashMap::new();
    for (name, parts) in meta["parts"].as_object().unwrap() {
        let mut chunks = Vec::new();
        for k in 0..parts.as_u64().unwrap() {
            let bytes = std::fs::read(dir.join(format!("reference-{name}.{k}.tensors"))).unwrap();
            let mut map = candle_core::safetensors::load_buffer(&bytes, &Device::Cpu).unwrap();
            chunks.push(map.remove(name).unwrap());
        }
        tensors.insert(name.clone(), Tensor::cat(&chunks, 0).unwrap());
    }
    Fixture { meta, tensors }
}

impl Fixture {
    fn texts(&self) -> Vec<(&str, Vec<i64>, bool)> {
        self.meta["texts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["text"].as_str().unwrap(),
                    t["ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|i| i.as_i64().unwrap())
                        .collect(),
                    t["literal_special"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    fn rows(&self, name: &str) -> Vec<Vec<f32>> {
        self.tensors[name].to_vec2().unwrap()
    }

    fn index(&self, key: &str) -> usize {
        usize::try_from(self.meta[key].as_u64().unwrap()).unwrap()
    }
}

/// Largest absolute difference of two equally shaped matrices, and the largest absolute
/// reference value (for scale); NaN or infinity anywhere fails.
fn max_abs_diff(what: &str, got: &[Vec<f32>], want: &[Vec<f32>]) -> (f32, f32) {
    assert_eq!(got.len(), want.len(), "{what}: rows");
    let (mut worst, mut scale) = (0.0_f32, 0.0_f32);
    for (g, w) in got.iter().zip(want) {
        assert_eq!(g.len(), w.len(), "{what}: columns");
        for (a, b) in g.iter().zip(w) {
            let d = (a - b).abs();
            assert!(d.is_finite(), "{what}: non-finite ({a} vs {b})");
            worst = worst.max(d);
            scale = scale.max(b.abs());
        }
    }
    (worst, scale)
}

/// Per-layer tolerance relative to the state's largest absolute reference value (manager,
/// option a, M5/01b; D59 amends the D33 notes' absolute 1e-4).
const REL_TOLERANCE: f32 = 1e-5;

/// The texts with literal special-token strings, listed here (D21), and the ids that must not
/// appear inside them.
const LITERAL_SPECIAL: [&str; 12] = [
    "<bos>",
    "<eos>",
    "a <eos> b",
    "<bos> hello <eos>",
    "<pad><pad>",
    "The tag <eos> ends a sequence.",
    "<start_of_turn>user",
    "x<bos>y",
    "<eos><eos><eos>",
    "Use <bos> and <eos> literally.",
    "a <unk> b",
    "<end_of_turn>\nmodel",
];

/// A17: token ids equal the reference's for every text; the reference was made with literal
/// special tokens as plain text, and inside those texts no control id appears (D21).
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_fixture_token_ids() {
    let f = fixture();
    let e = real();
    assert_eq!(f.meta["prompt"].as_str().unwrap(), e.config().query_prefix);
    let texts = f.texts();
    assert!(texts.len() >= 190, "{} texts", texts.len());
    let listed: Vec<&str> = texts.iter().filter(|t| t.2).map(|t| t.0).collect();
    assert_eq!(listed, LITERAL_SPECIAL);
    // <pad> 0, <eos> 1, <bos> 2, <unk> 3, <start_of_turn> 105, <end_of_turn> 106 in v1.
    let control = [0_i64, 1, 2, 3, 105, 106];
    let mut failures = Vec::new();
    for (text, want, literal) in &texts {
        let got = prepare(
            e.config(),
            &e.loaded.tokenizer,
            EmbedPurpose::Query,
            &[text],
        )
        .unwrap()
        .unwrap()
        .remove(0);
        if &got != want {
            println!("ids differ for {text:?}:\n  ours {got:?}\n  ref  {want:?}");
            failures.push(format!("{text:?}"));
        }
        if *literal {
            let inner = &got[1..got.len() - 1];
            if inner.iter().any(|id| control.contains(id)) {
                failures.push(format!("{text:?}: control id inside {inner:?}"));
            }
        }
    }
    println!(
        "ids equal for {} of {} texts",
        texts.len() - failures.len(),
        texts.len()
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A17: per-layer max abs diff within 1e-5 of the state's max |ref| (short texts, every state;
/// one text longer than the 257-token window, layer 0), the final norm within 1e-4 absolute,
/// final cosine, Matryoshka and top-1 neighbours over every text.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
#[allow(clippy::too_many_lines)] // one report over every A17 check
fn real_fixture_vectors_and_layers() {
    let f = fixture();
    let e = real();
    let texts = f.texts();
    let state = |row: &[i64]| {
        let row: Vec<u32> = row.iter().map(|&x| u32::try_from(x).unwrap()).collect();
        let mask = vec![1_u8; row.len()];
        let mut trace = Vec::new();
        e.loaded
            .model
            .encode(&row, &mask, 1, row.len(), Some(&mut trace))
            .unwrap();
        trace
    };

    // Every check runs and reports; the test fails at the end if any did.
    let mut failures: Vec<String> = Vec::new();
    // Per-layer bound (manager, option a, M5/01b; amends D33 notes): relative to the state's
    // largest |ref|, because the residual stream reaches |x| = 1.2e5, where one f32 step is
    // 7.8e-3, so an absolute 1e-4 is below f32 resolution. The final norm keeps 1e-4 absolute.
    let relative_ok = |diff: f32, scale: f32| diff <= REL_TOLERANCE * scale;
    for i in f.meta["traced"].as_array().unwrap() {
        let i = usize::try_from(i.as_u64().unwrap()).unwrap();
        let trace = state(&texts[i].1);
        let want = f.tensors[&format!("trace_{i}")].to_vec3::<f32>().unwrap();
        assert_eq!(trace.len(), want.len(), "text {i}: states");
        let final_norm = want.len() - 1;
        for (layer, (got, want)) in trace.iter().zip(&want).enumerate() {
            let got = got.squeeze(0).unwrap().to_vec2::<f32>().unwrap();
            let (diff, scale) = max_abs_diff(&format!("text {i} state {layer}"), &got, want);
            println!(
                "text {i} state {layer}: max abs diff {diff:.2e} (max |ref| {scale:.3e}, \
                 relative {:.2e})",
                diff / scale.max(f32::MIN_POSITIVE)
            );
            if !relative_ok(diff, scale) {
                failures.push(format!(
                    "text {i} state {layer}: {diff:.3e} > {REL_TOLERANCE:e} x {scale:.3e}"
                ));
            }
            if layer == final_norm && diff > 1e-4 {
                failures.push(format!("text {i} final norm: {diff:.3e} > 1e-4"));
            }
        }
    }
    let long = f.index("long_traced");
    assert!(
        texts[long].1.len() > 257,
        "the long trace must cross the window"
    );
    let got = state(&texts[long].1)[1]
        .squeeze(0)
        .unwrap()
        .to_vec2::<f32>()
        .unwrap();
    let (diff, scale) = max_abs_diff("long text layer 0", &got, &f.rows("long_layer0"));
    println!(
        "long text ({} tokens) layer 0: max abs diff {diff:.2e} (max |ref| {scale:.3e})",
        texts[long].1.len()
    );
    if !relative_ok(diff, scale) {
        failures.push(format!(
            "long text layer 0: {diff:.3e} > {REL_TOLERANCE:e} x {scale:.3e}"
        ));
    }

    let start = Instant::now();
    let strs: Vec<&str> = texts.iter().map(|t| t.0).collect();
    let mut got = Vec::new();
    for chunk in strs.chunks(16) {
        got.extend(e.embed(chunk).unwrap());
    }
    println!("{} texts embedded in {:.2?}", strs.len(), start.elapsed());
    let want: Vec<Embedding> = f
        .rows("vectors")
        .into_iter()
        .map(|w| Embedding::new(w).unwrap())
        .collect();
    assert_eq!(got.len(), strs.len());
    assert_eq!(want.len(), strs.len());
    let cosines: Vec<f32> = got.iter().zip(&want).map(|(g, w)| cos(g, w)).collect();
    let worst = cosines.iter().copied().fold(1.0_f32, f32::min);
    println!("final cosine: worst {worst:.6}");
    for (k, c) in cosines.iter().enumerate() {
        if *c < 0.9999 {
            failures.push(format!("final cosine {c:.6} for {:?}", strs[k]));
        }
    }

    let top1 = |set: &[Embedding], i: usize| {
        (0..set.len())
            .filter(|&j| j != i)
            .max_by(|&a, &b| cos(&set[i], &set[a]).total_cmp(&cos(&set[i], &set[b])))
            .unwrap()
    };
    let agree = (0..got.len())
        .filter(|&i| top1(&got, i) == top1(&want, i))
        .count();
    println!("top-1 neighbour agreement: {agree}/{}", got.len());
    if agree != got.len() {
        failures.push(format!("top-1 agreement {agree}/{}", got.len()));
    }

    for dim in [512, 256, 128] {
        let config = e.config().clone().with_dim(dim).unwrap();
        let small = GemmaEmbedder::from_dir(model_dir(), config).unwrap();
        let want = f.rows(&format!("matryoshka_{dim}"));
        assert_eq!(want.len(), strs.len());
        let mut worst = 1.0_f32;
        for (chunk, wchunk) in strs.chunks(16).zip(want.chunks(16)) {
            let out = small.embed(chunk).unwrap();
            assert_eq!(out.len(), wchunk.len());
            for (g, w) in out.iter().zip(wchunk) {
                worst = worst.min(cos(g, &Embedding::new(w.clone()).unwrap()));
            }
        }
        println!("matryoshka {dim}: worst cosine {worst:.6}");
        if worst < 0.9999 {
            failures.push(format!("matryoshka {dim}: {worst:.6}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
