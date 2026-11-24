//! A tiny EmbeddingGemma-shaped model for the offline tests (spec M5/01 "Tests to add first"):
//! three layers (sliding, global, sliding), deterministic weights, written as safetensors plus
//! configs into a private temp dir with every file pinned, so the real load and forward paths
//! run without the real weights. Also an independent naive f64 reference of the whole forward
//! pass (A7b), written from the Hugging Face definitions rather than from `model.rs`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use candle_core::{DType, Device, Tensor};
use serde_json::{Value, json};

use super::load::sha256_hex;
use super::{
    CONFIG_FILE, DENSE1_CONFIG_FILE, DENSE1_WEIGHTS_FILE, DENSE2_CONFIG_FILE, DENSE2_WEIGHTS_FILE,
    GemmaConfig, MODEL_FILES, POOLING_FILE, TOKENIZER_FILE, WEIGHTS_FILE,
};

/// A tiny BPE `tokenizer.json` shaped like Gemma's: a single template
/// `<bos> $A <eos>` and pair template `<bos> $A <eos> <bos> $B <eos>` (for which
/// `kitoken` only exposes sub-sequence positions), `<pad>` = 10, no unknown token.
pub(super) const GEMMA_LIKE: &str = r#"{
  "version": "1.0", "truncation": null, "padding": null, "added_tokens": [
    {"id": 3, "content": "<bos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 4, "content": "<eos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 10, "content": "<pad>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 13, "content": "<start_of_turn>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 14, "content": "<unused>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": false}],
  "normalizer": null,
  "pre_tokenizer": {"type": "WhitespaceSplit"},
  "post_processor": {"type": "TemplateProcessing",
    "single": [{"SpecialToken": {"id": "<bos>", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}}, {"SpecialToken": {"id": "<eos>", "type_id": 0}}],
    "pair": [{"SpecialToken": {"id": "<bos>", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}}, {"SpecialToken": {"id": "<eos>", "type_id": 0}},
             {"SpecialToken": {"id": "<bos>", "type_id": 1}}, {"Sequence": {"id": "B", "type_id": 1}}, {"SpecialToken": {"id": "<eos>", "type_id": 1}}],
    "special_tokens": {"<bos>": {"id": "<bos>", "ids": [3], "tokens": ["<bos>"]}, "<eos>": {"id": "<eos>", "ids": [4], "tokens": ["<eos>"]}}},
  "decoder": null,
  "model": {"type": "BPE", "dropout": null, "unk_token": null, "continuing_subword_prefix": null,
    "end_of_word_suffix": null, "fuse_unk": false, "byte_fallback": false, "ignore_merges": false,
    "vocab": {"a": 0, "b": 1, "ab": 2, "<bos>": 3, "<eos>": 4, "<": 5, "e": 6, "o": 7, "s": 8, ">": 9,
              "<pad>": 10, ">a": 11, "é": 12, "<start_of_turn>": 13, "<unused>": 14},
    "merges": [["a", "b"], [">", "a"]]}
}"#;

/// Architecture of the tiny model. The values differ from each other on purpose (query scale
/// is not `head_dim ** -0.5`, the two `RoPE` bases differ, the window is shorter than the test
/// sequences), so a mix-up changes the output.
#[derive(Debug, Clone)]
pub(super) struct Spec {
    pub(super) hidden: usize,
    pub(super) heads: usize,
    pub(super) kv_heads: usize,
    pub(super) head_dim: usize,
    pub(super) intermediate: usize,
    pub(super) vocab: usize,
    pub(super) max_positions: usize,
    /// As in `config.json`; the effective per-side bound is `sliding_window / 2 + 1`.
    pub(super) sliding_window: usize,
    pub(super) layer_types: Vec<&'static str>,
    pub(super) rope_global: f64,
    pub(super) rope_local: f64,
    pub(super) query_pre_attn_scalar: u32,
    pub(super) eps: f64,
    pub(super) dense: [(usize, usize); 2],
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            hidden: 8,
            heads: 2,
            kv_heads: 1,
            head_dim: 4,
            intermediate: 12,
            vocab: 16,
            max_positions: 32,
            sliding_window: 4,
            layer_types: vec!["sliding_attention", "full_attention", "sliding_attention"],
            rope_global: 1000.0,
            rope_local: 10.0,
            query_pre_attn_scalar: 3,
            eps: 1e-6,
            dense: [(8, 16), (16, 768)],
        }
    }
}

impl Spec {
    pub(super) fn config(&self) -> Value {
        json!({
            "architectures": ["Gemma3TextModel"],
            "model_type": "gemma3_text",
            "attention_bias": false,
            "attn_logit_softcapping": null,
            "final_logit_softcapping": null,
            "head_dim": self.head_dim,
            "hidden_activation": "gelu_pytorch_tanh",
            "hidden_size": self.hidden,
            "intermediate_size": self.intermediate,
            "layer_types": self.layer_types,
            "max_position_embeddings": self.max_positions,
            "num_attention_heads": self.heads,
            "num_hidden_layers": self.layer_types.len(),
            "num_key_value_heads": self.kv_heads,
            "query_pre_attn_scalar": self.query_pre_attn_scalar,
            "rms_norm_eps": self.eps,
            "rope_local_base_freq": self.rope_local,
            "rope_scaling": null,
            "rope_theta": self.rope_global,
            "sliding_window": self.sliding_window,
            "use_bidirectional_attention": true,
            "vocab_size": self.vocab,
        })
    }

    pub(super) fn pooling() -> Value {
        json!({
            "word_embedding_dimension": 8,
            "pooling_mode_cls_token": false,
            "pooling_mode_mean_tokens": true,
            "pooling_mode_max_tokens": false,
            "pooling_mode_mean_sqrt_len_tokens": false,
            "pooling_mode_weightedmean_tokens": false,
            "pooling_mode_lasttoken": false,
            "include_prompt": true
        })
    }

    pub(super) fn dense_config((inp, out): (usize, usize)) -> Value {
        json!({"in_features": inp, "out_features": out, "bias": false,
               "activation_function": "torch.nn.modules.linear.Identity"})
    }
}

/// A tensor as shape plus row-major f32 data.
pub(super) type Raw = (Vec<usize>, Vec<f32>);

/// Deterministic values: `scale * sin(seed + 0.731 i)`.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn values(seed: f64, n: usize, scale: f64) -> Vec<f32> {
    (0..n)
        .map(|i| (scale * (seed + 0.731 * i as f64).sin()) as f32)
        .collect()
}

/// The encoder's tensors by name.
#[allow(clippy::cast_precision_loss)]
pub(super) fn encoder_weights(s: &Spec) -> BTreeMap<String, Raw> {
    let mut w = BTreeMap::new();
    let mut seed = 0.0;
    let mut put = |name: String, shape: Vec<usize>, scale: f64| {
        seed += 1.3;
        let n = shape.iter().product();
        w.insert(name, (shape, values(seed, n, scale)));
    };
    let h = s.hidden;
    put("embed_tokens.weight".into(), vec![s.vocab, h], 0.5);
    put("norm.weight".into(), vec![h], 0.2);
    for i in 0..s.layer_types.len() {
        let p = |n: &str| format!("layers.{i}.{n}.weight");
        let lin = |inp: usize| 1.0 / (inp as f64).sqrt();
        put(p("self_attn.q_proj"), vec![s.heads * s.head_dim, h], lin(h));
        put(
            p("self_attn.k_proj"),
            vec![s.kv_heads * s.head_dim, h],
            lin(h),
        );
        put(
            p("self_attn.v_proj"),
            vec![s.kv_heads * s.head_dim, h],
            lin(h),
        );
        put(
            p("self_attn.o_proj"),
            vec![h, s.heads * s.head_dim],
            lin(s.heads * s.head_dim),
        );
        put(p("self_attn.q_norm"), vec![s.head_dim], 0.3);
        put(p("self_attn.k_norm"), vec![s.head_dim], 0.3);
        put(p("mlp.gate_proj"), vec![s.intermediate, h], lin(h));
        put(p("mlp.up_proj"), vec![s.intermediate, h], lin(h));
        put(
            p("mlp.down_proj"),
            vec![h, s.intermediate],
            lin(s.intermediate),
        );
        for n in [
            "input_layernorm",
            "post_attention_layernorm",
            "pre_feedforward_layernorm",
            "post_feedforward_layernorm",
        ] {
            put(p(n), vec![h], 0.2);
        }
    }
    w
}

/// The weights of Dense layer `i` (0 or 1).
#[allow(clippy::cast_precision_loss)]
pub(super) fn dense_weights(s: &Spec, i: usize) -> BTreeMap<String, Raw> {
    let (inp, out) = s.dense[i];
    let scale = 1.0 / (inp as f64).sqrt();
    BTreeMap::from([(
        "linear.weight".to_owned(),
        (
            vec![out, inp],
            values(100.0 + 7.0 * i as f64, out * inp, scale),
        ),
    )])
}

/// Safetensors bytes of `tensors`, each stored as `dtype`.
pub(super) fn safetensors(tensors: &BTreeMap<String, Raw>, dtype: DType) -> Vec<u8> {
    let map: HashMap<String, Tensor> = tensors
        .iter()
        .map(|(name, (shape, data))| {
            let t = Tensor::from_vec(data.clone(), shape.as_slice(), &Device::Cpu)
                .and_then(|t| t.to_dtype(dtype))
                .unwrap();
            (name.clone(), t)
        })
        .collect();
    let dir = super::tests::temp_dir();
    let path = dir.path().join("t.safetensors");
    candle_core::safetensors::save(&map, &path).unwrap();
    std::fs::read(path).unwrap()
}

/// The eight model files of the tiny model, by local name.
pub(super) fn files(s: &Spec) -> BTreeMap<&'static str, Vec<u8>> {
    let json = |v: &Value| serde_json::to_vec_pretty(v).unwrap();
    BTreeMap::from([
        (CONFIG_FILE, json(&s.config())),
        (WEIGHTS_FILE, safetensors(&encoder_weights(s), DType::F32)),
        (TOKENIZER_FILE, GEMMA_LIKE.as_bytes().to_vec()),
        (POOLING_FILE, json(&Spec::pooling())),
        (DENSE1_CONFIG_FILE, json(&Spec::dense_config(s.dense[0]))),
        (
            DENSE1_WEIGHTS_FILE,
            safetensors(&dense_weights(s, 0), DType::F32),
        ),
        (DENSE2_CONFIG_FILE, json(&Spec::dense_config(s.dense[1]))),
        (
            DENSE2_WEIGHTS_FILE,
            safetensors(&dense_weights(s, 1), DType::F32),
        ),
    ])
}

/// Writes `files` into `dir` and returns a config pinning each one, with an empty prefix for
/// both purposes (so the tiny tokenizer sees only the test text).
pub(super) fn write(dir: &Path, files: &BTreeMap<&'static str, Vec<u8>>) -> GemmaConfig {
    let mut config = GemmaConfig {
        query_prefix: String::new(),
        document_prefix: String::new(),
        ..GemmaConfig::default()
    };
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
        config = config.with_sha256(name, &sha256_hex(bytes)).unwrap();
    }
    assert_eq!(files.len(), MODEL_FILES.len());
    config
}

// ---- Naive reference (f64, one unpadded sequence) ----

fn get<'a>(w: &'a BTreeMap<String, Raw>, name: &str) -> &'a [f32] {
    &w[name].1
}

/// `W x` for a row-major `[out, in]` weight.
fn matvec(weight: &[f32], x: &[f64]) -> Vec<f64> {
    weight
        .chunks_exact(x.len())
        .map(|row| row.iter().zip(x).map(|(w, v)| f64::from(*w) * v).sum())
        .collect()
}

/// Gemma `RMSNorm`: `x / sqrt(mean(x²) + eps) * (1 + w)`.
#[allow(clippy::cast_precision_loss)]
fn rms(x: &[f64], w: &[f32], eps: f64) -> Vec<f64> {
    let ms = x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64;
    let d = (ms + eps).sqrt();
    x.iter()
        .zip(w)
        .map(|(v, w)| v / d * (1.0 + f64::from(*w)))
        .collect()
}

/// Rotate-half `RoPE` at position `pos`.
#[allow(clippy::cast_precision_loss)]
fn rope(x: &[f64], pos: usize, base: f64) -> Vec<f64> {
    let d = x.len();
    let half = d / 2;
    let mut out = vec![0.0; d];
    for i in 0..half {
        let theta = pos as f64 / base.powf((2 * i) as f64 / d as f64);
        let (s, c) = theta.sin_cos();
        out[i] = x[i] * c - x[i + half] * s;
        out[i + half] = x[i + half] * c + x[i] * s;
    }
    out
}

fn gelu_tanh(x: f64) -> f64 {
    0.5 * x * (1.0 + ((2.0 / std::f64::consts::PI).sqrt() * (x + 0.044_715 * x.powi(3))).tanh())
}

/// The naive forward pass of one sequence: the final hidden state of every token (after the
/// final norm), and the projected vector (mean over all tokens, two Dense layers).
#[allow(
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]
pub(super) fn reference(s: &Spec, ids: &[u32]) -> (Vec<Vec<f64>>, Vec<f64>) {
    let w = encoder_weights(s);
    let (h, hd, n) = (s.hidden, s.head_dim, ids.len());
    let embed = get(&w, "embed_tokens.weight");
    let scale = f64::from((h as f32).sqrt());
    let mut x: Vec<Vec<f64>> = ids
        .iter()
        .map(|&id| {
            let row = id as usize * h;
            embed[row..row + h]
                .iter()
                .map(|v| f64::from(*v) * scale)
                .collect()
        })
        .collect();
    let per_side = s.sliding_window / 2; // keys within this distance on each side
    for (l, kind) in s.layer_types.iter().enumerate() {
        let p = |name: &str| format!("layers.{l}.{name}.weight");
        let sliding = *kind == "sliding_attention";
        let base = if sliding { s.rope_local } else { s.rope_global };
        let hn: Vec<Vec<f64>> = x
            .iter()
            .map(|t| rms(t, get(&w, &p("input_layernorm")), s.eps))
            .collect();
        let heads = |name: &str, norm: &str, count: usize| -> Vec<Vec<Vec<f64>>> {
            hn.iter()
                .enumerate()
                .map(|(pos, t)| {
                    matvec(get(&w, &p(name)), t)
                        .chunks_exact(hd)
                        .take(count)
                        .map(|head| rope(&rms(head, get(&w, &p(norm)), s.eps), pos, base))
                        .collect()
                })
                .collect()
        };
        let q = heads("self_attn.q_proj", "self_attn.q_norm", s.heads);
        let k = heads("self_attn.k_proj", "self_attn.k_norm", s.kv_heads);
        let v: Vec<Vec<Vec<f64>>> = hn
            .iter()
            .map(|t| {
                matvec(get(&w, &p("self_attn.v_proj")), t)
                    .chunks_exact(hd)
                    .map(<[f64]>::to_vec)
                    .collect()
            })
            .collect();
        let group = s.heads / s.kv_heads;
        let scale = 1.0 / f64::from(s.query_pre_attn_scalar).sqrt();
        let mut attn: Vec<Vec<f64>> = vec![Vec::with_capacity(s.heads * hd); n];
        for (i, out) in attn.iter_mut().enumerate() {
            #[allow(clippy::needless_range_loop)] // head also picks its kv head
            for head in 0..s.heads {
                let kv = head / group;
                let visible: Vec<usize> = (0..n)
                    .filter(|&j| !sliding || i.abs_diff(j) <= per_side)
                    .collect();
                let scores: Vec<f64> = visible
                    .iter()
                    .map(|&j| {
                        q[i][head]
                            .iter()
                            .zip(&k[j][kv])
                            .map(|(a, b)| a * b)
                            .sum::<f64>()
                            * scale
                    })
                    .collect();
                let max = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let exps: Vec<f64> = scores.iter().map(|sc| (sc - max).exp()).collect();
                let total: f64 = exps.iter().sum();
                let mut mixed = vec![0.0; hd];
                for (e, &j) in exps.iter().zip(&visible) {
                    for (m, val) in mixed.iter_mut().zip(&v[j][kv]) {
                        *m += e / total * val;
                    }
                }
                out.extend(mixed);
            }
        }
        for (t, a) in x.iter_mut().zip(&attn) {
            let o = rms(
                &matvec(get(&w, &p("self_attn.o_proj")), a),
                get(&w, &p("post_attention_layernorm")),
                s.eps,
            );
            for (xv, ov) in t.iter_mut().zip(o) {
                *xv += ov;
            }
            let hn = rms(t, get(&w, &p("pre_feedforward_layernorm")), s.eps);
            let gate = matvec(get(&w, &p("mlp.gate_proj")), &hn);
            let up = matvec(get(&w, &p("mlp.up_proj")), &hn);
            let inner: Vec<f64> = gate
                .iter()
                .zip(&up)
                .map(|(g, u)| gelu_tanh(*g) * u)
                .collect();
            let ff = rms(
                &matvec(get(&w, &p("mlp.down_proj")), &inner),
                get(&w, &p("post_feedforward_layernorm")),
                s.eps,
            );
            for (xv, fv) in t.iter_mut().zip(ff) {
                *xv += fv;
            }
        }
    }
    let hidden: Vec<Vec<f64>> = x
        .iter()
        .map(|t| rms(t, get(&w, "norm.weight"), s.eps))
        .collect();
    let mut pooled = vec![0.0; h];
    for t in &hidden {
        for (p, v) in pooled.iter_mut().zip(t) {
            *p += v / n as f64;
        }
    }
    let d1 = matvec(get(&dense_weights(s, 0), "linear.weight"), &pooled);
    let d2 = matvec(get(&dense_weights(s, 1), "linear.weight"), &d1);
    (hidden, d2)
}

/// Writes the tiny model, plus a `pins.sha256` for it, into `$ARC_TINY_OUT` for
/// `scripts/embedding-reference/make_fixture.py --tiny` (which makes `tiny-reference.json`).
#[test]
#[ignore = "writes the tiny model for make_fixture.py --tiny; needs ARC_TINY_OUT"]
fn write_tiny_model() {
    use std::fmt::Write as _;
    let out = std::path::PathBuf::from(std::env::var_os("ARC_TINY_OUT").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let mut pins = String::new();
    for (name, bytes) in &files(&Spec::default()) {
        std::fs::write(out.join(name), bytes).unwrap();
        writeln!(pins, "{}  {name}", sha256_hex(bytes)).unwrap();
    }
    std::fs::write(out.join("pins.sha256"), pins).unwrap();
}
