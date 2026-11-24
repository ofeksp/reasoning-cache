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

/// The committed reference fixture (A17).
struct Fixture {
    meta: Value,
    tensors: HashMap<String, Tensor>,
}

fn fixture() -> Fixture {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embeddinggemma");
    let meta = serde_json::from_slice(&std::fs::read(dir.join("reference.json")).unwrap()).unwrap();
    let bytes = std::fs::read(dir.join("reference.tensors")).unwrap();
    let tensors = candle_core::safetensors::load_buffer(&bytes, &Device::Cpu).unwrap();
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
}

/// A17: token ids equal the reference except for the D21 literal-special-token texts.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_fixture_token_ids() {
    let f = fixture();
    let e = real();
    assert_eq!(f.meta["prompt"].as_str().unwrap(), e.config().query_prefix);
    let (mut same, mut special_diff) = (0, 0);
    for (text, want, literal) in f.texts() {
        let got = prepare(
            e.config(),
            &e.loaded.tokenizer,
            EmbedPurpose::Query,
            &[text],
        )
        .unwrap()
        .unwrap()
        .remove(0);
        if literal {
            special_diff += usize::from(got != want);
        } else {
            assert_eq!(got, want, "{text:?}");
            same += 1;
        }
    }
    println!("ids equal for {same} texts; {special_diff} literal-special texts differ (D21)");
}

/// A17: per-layer max abs diff, final cosine, Matryoshka, top-1 neighbours.
#[test]
#[ignore = "needs the real weights: run scripts/fetch-model.sh first"]
fn real_fixture_vectors_and_layers() {
    let f = fixture();
    let e = real();
    let texts: Vec<&str> = f.texts().iter().map(|t| t.0).collect();
    let ids: Vec<Vec<i64>> = f.texts().into_iter().map(|t| t.1).collect();

    // Per-layer states, one text at a time, on the reference's own ids.
    for i in f.meta["traced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| usize::try_from(i.as_u64().unwrap()).unwrap())
    {
        let row: Vec<u32> = ids[i].iter().map(|&x| u32::try_from(x).unwrap()).collect();
        let mask = vec![1_u8; row.len()];
        let mut trace = Vec::new();
        e.loaded
            .model
            .encode(&row, &mask, 1, row.len(), Some(&mut trace))
            .unwrap();
        let want = f.tensors[&format!("hidden_{i}")].to_vec3::<f32>().unwrap();
        assert_eq!(trace.len(), want.len());
        for (layer, (got, want)) in trace.iter().zip(&want).enumerate() {
            let got = got.squeeze(0).unwrap().to_vec2::<f32>().unwrap();
            let diff = got
                .iter()
                .flatten()
                .zip(want.iter().flatten())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            println!("text {i} state {layer}: max abs diff {diff:.2e}");
            assert!(diff <= 1e-4, "text {i} state {layer}: {diff}");
        }
    }

    let start = Instant::now();
    let mut got = Vec::new();
    for chunk in texts.chunks(16) {
        got.extend(e.embed(chunk).unwrap());
    }
    println!("{} texts embedded in {:.2?}", texts.len(), start.elapsed());
    let want = f.rows("vectors");
    let mut worst = 1.0_f32;
    for (g, w) in got.iter().zip(&want) {
        let w = Embedding::new(w.clone()).unwrap();
        worst = worst.min(cos(g, &w));
    }
    println!("final cosine: worst {worst:.6}");
    assert!(worst >= 0.9999, "{worst}");

    // Top-1 neighbour agreement over the fixture.
    let want_e: Vec<Embedding> = want
        .iter()
        .map(|w| Embedding::new(w.clone()).unwrap())
        .collect();
    let top1 = |set: &[Embedding], i: usize| {
        (0..set.len())
            .filter(|&j| j != i)
            .max_by(|&a, &b| cos(&set[i], &set[a]).total_cmp(&cos(&set[i], &set[b])))
            .unwrap()
    };
    let agree = (0..got.len())
        .filter(|&i| top1(&got, i) == top1(&want_e, i))
        .count();
    println!("top-1 neighbour agreement: {agree}/{}", got.len());
    assert_eq!(agree, got.len());

    // Matryoshka against the reference's truncated-then-normalised vectors.
    for dim in [512, 256, 128] {
        let config = e.config().clone().with_dim(dim).unwrap();
        let small = GemmaEmbedder::from_dir(model_dir(), config).unwrap();
        let want = f.rows(&format!("matryoshka_{dim}"));
        let mut worst = 1.0_f32;
        for (chunk, wchunk) in texts.chunks(16).zip(want.chunks(16)) {
            for (g, w) in small.embed(chunk).unwrap().iter().zip(wchunk) {
                worst = worst.min(cos(g, &Embedding::new(w.clone()).unwrap()));
            }
        }
        println!("matryoshka {dim}: worst cosine {worst:.6}");
        assert!(worst >= 0.9999, "{dim}: {worst}");
    }
}
