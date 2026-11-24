//! The EmbeddingGemma v1 network on candle (paper §3.4; D33 notes, D59): a bidirectional
//! Gemma 3 text encoder, masked mean pooling, and the two bias-free Dense layers of the
//! sentence-transformers head. Ported from Hugging Face `transformers` 5.22.2
//! (`models/gemma3/modeling_gemma3.py`, `configuration_gemma3.py`) and sentence-transformers
//! 6.2.0 (`Pooling`, `Dense`), the versions the A17 reference fixture is made with.
//!
//! Every architecture value comes from the pinned configuration files and is checked against
//! the tensor shapes; anything this module does not implement is refused at load (A7).

use std::collections::HashMap;

use candle_core::{DType, Device, Module, Tensor};
use candle_nn::Linear;
use serde_json::Value;

use super::load::backend_err;
use crate::embedder::EmbedError;

/// A candle error, as a backend error with a fixed context.
pub(super) fn candle_err(e: candle_core::Error) -> EmbedError {
    backend_err("candle", e)
}

/// The only activation the pinned config names (`gelu_pytorch_tanh`, the tanh approximation).
const HIDDEN_ACTIVATION: &str = "gelu_pytorch_tanh";
/// The sentence-transformers name of the identity activation of a Dense layer.
const IDENTITY: &str = "torch.nn.modules.linear.Identity";
/// Additive mask value for a key a query must not see. Finite, so a query row with no visible
/// key (a padding position on a sliding layer) averages instead of producing NaN that would
/// reach other rows through `0 × NaN`.
const MASKED: f32 = -1e30;

/// Architecture of the Gemma 3 text encoder, from `config.json` (A7).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Arch {
    pub(super) hidden: usize,
    pub(super) layers: usize,
    pub(super) heads: usize,
    pub(super) kv_heads: usize,
    pub(super) head_dim: usize,
    /// `heads × head_dim` and `kv_heads × head_dim`, checked for overflow.
    pub(super) q_width: usize,
    pub(super) kv_width: usize,
    pub(super) intermediate: usize,
    pub(super) vocab: usize,
    pub(super) max_positions: usize,
    pub(super) eps: f64,
    /// Exclusive per-side bound of the sliding window: a query at `i` sees keys at `j` with
    /// `|i - j| < window`.
    pub(super) window: usize,
    /// Per layer: `true` for a sliding-window layer, `false` for a global one.
    pub(super) sliding: Vec<bool>,
    pub(super) rope_global: f64,
    pub(super) rope_local: f64,
    /// `query_pre_attn_scalar ** -0.5`.
    pub(super) query_scale: f64,
}

/// A JSON object field, or an `UnsupportedModel` error naming `file`.
fn field<'a>(v: &'a Value, file: &str, key: &str) -> Result<&'a Value, EmbedError> {
    v.get(key)
        .ok_or_else(|| unsupported(file, format!("missing `{key}`")))
}

fn unsupported(file: &str, reason: impl Into<String>) -> EmbedError {
    EmbedError::UnsupportedModel {
        file: file.to_owned(),
        reason: reason.into(),
    }
}

fn positive(v: &Value, file: &str, key: &str) -> Result<usize, EmbedError> {
    field(v, file, key)?
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| unsupported(file, format!("`{key}` must be a positive integer")))
}

fn finite_positive(v: &Value, file: &str, key: &str) -> Result<f64, EmbedError> {
    field(v, file, key)?
        .as_f64()
        .filter(|x| x.is_finite() && *x > 0.0)
        .ok_or_else(|| unsupported(file, format!("`{key}` must be a positive number")))
}

/// Requires `key` to be absent, `null` or equal to `want`.
fn absent_or(v: &Value, file: &str, key: &str, want: &Value) -> Result<(), EmbedError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(x) if x == want => Ok(()),
        Some(x) => Err(unsupported(file, format!("`{key}` = {x} is not supported"))),
    }
}

fn parse_json(bytes: &[u8], file: &str) -> Result<Value, EmbedError> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| unsupported(file, format!("not JSON: {e}")))?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(unsupported(file, "not a JSON object"))
    }
}

impl Arch {
    /// Reads `config.json` (`gemma3_text` with bidirectional attention).
    pub(super) fn from_config(bytes: &[u8], file: &str) -> Result<Self, EmbedError> {
        let v = parse_json(bytes, file)?;
        let s = |key: &str| field(&v, file, key).map(|x| x.as_str().unwrap_or_default());
        if s("model_type")? != "gemma3_text" {
            return Err(unsupported(file, "`model_type` must be \"gemma3_text\""));
        }
        if s("hidden_activation")? != HIDDEN_ACTIVATION {
            return Err(unsupported(
                file,
                format!("`hidden_activation` must be \"{HIDDEN_ACTIVATION}\""),
            ));
        }
        // An encoder (EmbeddingGemma): causal Gemma 3 is not implemented.
        if field(&v, file, "use_bidirectional_attention")?.as_bool() != Some(true) {
            return Err(unsupported(
                file,
                "`use_bidirectional_attention` must be true",
            ));
        }
        absent_or(&v, file, "attention_bias", &Value::Bool(false))?;
        absent_or(&v, file, "attn_logit_softcapping", &Value::Null)?;
        absent_or(&v, file, "rope_scaling", &Value::Null)?;
        if v.get("rope_parameters").is_some_and(|p| !p.is_null()) {
            return Err(unsupported(
                file,
                "`rope_parameters` is not supported (expected `rope_theta` and \
                 `rope_local_base_freq`)",
            ));
        }
        let layers = positive(&v, file, "num_hidden_layers")?;
        let types = field(&v, file, "layer_types")?
            .as_array()
            .ok_or_else(|| unsupported(file, "`layer_types` must be a list"))?;
        if types.len() != layers {
            return Err(unsupported(
                file,
                "`layer_types` length differs from `num_hidden_layers`",
            ));
        }
        let sliding = types
            .iter()
            .map(|t| match t.as_str() {
                Some("sliding_attention") => Ok(true),
                Some("full_attention") => Ok(false),
                _ => Err(unsupported(file, format!("unsupported layer type {t}"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let heads = positive(&v, file, "num_attention_heads")?;
        let kv_heads = positive(&v, file, "num_key_value_heads")?;
        if heads % kv_heads != 0 {
            return Err(unsupported(
                file,
                "`num_attention_heads` is not a multiple of `num_key_value_heads`",
            ));
        }
        let head_dim = positive(&v, file, "head_dim")?;
        if head_dim % 2 != 0 {
            return Err(unsupported(file, "`head_dim` must be even (RoPE)"));
        }
        let sliding_window = positive(&v, file, "sliding_window")?;
        let query_pre_attn_scalar = finite_positive(&v, file, "query_pre_attn_scalar")?;
        let eps = finite_positive(&v, file, "rms_norm_eps")?;
        // The norm runs in f32: an eps that rounds to 0 there would divide by zero on a zero row.
        #[allow(clippy::cast_possible_truncation)] // checked right here
        if !((eps as f32) > 0.0 && eps < 1.0) {
            return Err(unsupported(file, "`rms_norm_eps` must be in (0, 1) in f32"));
        }
        let too_large = || unsupported(file, "attention width overflows");
        let q_width = heads.checked_mul(head_dim).ok_or_else(too_large)?;
        let kv_width = kv_heads.checked_mul(head_dim).ok_or_else(too_large)?;
        Ok(Self {
            hidden: positive(&v, file, "hidden_size")?,
            layers,
            heads,
            kv_heads,
            head_dim,
            q_width,
            kv_width,
            intermediate: positive(&v, file, "intermediate_size")?,
            vocab: positive(&v, file, "vocab_size")?,
            max_positions: positive(&v, file, "max_position_embeddings")?,
            eps,
            // transformers 5.22.2 `Gemma3TextConfig.__post_init__`: with bidirectional
            // attention, `sliding_window = sliding_window // 2 + 1` (exclusive bound), and
            // `_bidirectional_window_overlay` lets a query see keys with
            // `abs(q_idx - kv_idx) < sliding_window`. For v1 (512) that is 256 tokens per side.
            window: sliding_window / 2 + 1,
            sliding,
            rope_global: finite_positive(&v, file, "rope_theta")?,
            rope_local: finite_positive(&v, file, "rope_local_base_freq")?,
            query_scale: query_pre_attn_scalar.powf(-0.5),
        })
    }
}

/// Checks a sentence-transformers `Pooling` config: masked mean over the token embeddings,
/// prompt tokens included (as in the pinned `1_Pooling/config.json`), of width `hidden`.
pub(super) fn check_pooling(bytes: &[u8], file: &str, hidden: usize) -> Result<(), EmbedError> {
    let v = parse_json(bytes, file)?;
    if positive(&v, file, "word_embedding_dimension")? != hidden {
        return Err(unsupported(
            file,
            "`word_embedding_dimension` differs from the encoder's hidden size",
        ));
    }
    let Some(map) = v.as_object() else {
        return Err(unsupported(file, "not a JSON object"));
    };
    for (key, value) in map {
        if let Some(mode) = key.strip_prefix("pooling_mode_") {
            let on = value
                .as_bool()
                .ok_or_else(|| unsupported(file, format!("`{key}` must be a boolean")))?;
            if on != (mode == "mean_tokens") {
                return Err(unsupported(file, "only mean pooling is supported"));
            }
        }
    }
    if map.get("pooling_mode_mean_tokens").and_then(Value::as_bool) != Some(true) {
        return Err(unsupported(file, "only mean pooling is supported"));
    }
    if field(&v, file, "include_prompt")?.as_bool() != Some(true) {
        return Err(unsupported(file, "`include_prompt` must be true"));
    }
    Ok(())
}

/// Reads a sentence-transformers `Dense` config: `(in_features, out_features)`; bias and any
/// activation other than identity are refused.
pub(super) fn dense_shape(bytes: &[u8], file: &str) -> Result<(usize, usize), EmbedError> {
    let v = parse_json(bytes, file)?;
    if field(&v, file, "bias")?.as_bool() != Some(false) {
        return Err(unsupported(
            file,
            "a Dense layer with bias is not supported",
        ));
    }
    if field(&v, file, "activation_function")?.as_str() != Some(IDENTITY) {
        return Err(unsupported(
            file,
            format!("only the `{IDENTITY}` activation is supported"),
        ));
    }
    Ok((
        positive(&v, file, "in_features")?,
        positive(&v, file, "out_features")?,
    ))
}

/// Safetensors bytes as tensors, through candle's safe in-memory loader (no mmap, D33).
fn tensors(bytes: &[u8], file: &str) -> Result<HashMap<String, Tensor>, EmbedError> {
    candle_core::safetensors::load_buffer(bytes, &Device::Cpu)
        .map_err(|e| unsupported(file, format!("not a valid safetensors file: {e}")))
}

/// Takes named tensors out of a file's tensor map, each checked for shape and dtype (f32
/// only; f16 is refused, D21), and refuses any tensor left over.
struct Tensors<'a> {
    file: &'a str,
    map: HashMap<String, Tensor>,
}

impl Tensors<'_> {
    fn take(&mut self, name: &str, shape: &[usize]) -> Result<Tensor, EmbedError> {
        let t = self
            .map
            .remove(name)
            .ok_or_else(|| unsupported(self.file, format!("missing tensor `{name}`")))?;
        if t.dtype() != DType::F32 {
            return Err(unsupported(
                self.file,
                format!("tensor `{name}` is {:?}, only f32 is supported", t.dtype()),
            ));
        }
        if t.dims() != shape {
            return Err(unsupported(
                self.file,
                format!(
                    "tensor `{name}` has shape {:?}, expected {shape:?}",
                    t.dims()
                ),
            ));
        }
        Ok(t)
    }

    fn finish(self) -> Result<(), EmbedError> {
        let mut left: Vec<&String> = self.map.keys().collect();
        left.sort();
        match left.first() {
            None => Ok(()),
            Some(name) => Err(unsupported(
                self.file,
                format!("unexpected tensor `{name}`"),
            )),
        }
    }
}

/// Gemma's `RMSNorm`: `x * rsqrt(mean(x²) + eps) * (1 + weight)`; `scale` is `1 + weight`.
#[derive(Debug, Clone)]
struct RmsNorm {
    scale: Tensor,
    eps: f64,
}

impl RmsNorm {
    fn new(weight: &Tensor, eps: f64) -> Result<Self, EmbedError> {
        Ok(Self {
            scale: (weight + 1.0).map_err(candle_err)?,
            eps,
        })
    }

    /// `x` must be contiguous (`candle_nn::ops::rms_norm`, which computes
    /// `x / sqrt(mean(x²) + eps) * scale` in one pass, accumulating in f32).
    #[allow(clippy::cast_possible_truncation)] // eps checked to stay positive in f32 at load
    fn forward(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        candle_nn::ops::rms_norm(x, &self.scale, self.eps as f32)
    }
}

/// `RoPE` tables for one base, `[max_positions, head_dim / 2]`, computed in f32 the way
/// transformers does (`inv_freq = 1 / base ** (2i / dim)`, angle = position × `inv_freq`).
#[derive(Debug, Clone)]
struct Rope {
    cos: Tensor,
    sin: Tensor,
}

impl Rope {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // small exact ints; f32 like the reference
    /// Tables for positions `0..rows` (the effective `max_tokens`, already capped).
    fn new(base: f64, head_dim: usize, rows: usize) -> Result<Self, EmbedError> {
        let half = head_dim / 2;
        let len = rows
            .checked_mul(half)
            .filter(|&n| n <= isize::MAX as usize / 4)
            .ok_or_else(|| unsupported(super::CONFIG_FILE, "RoPE table size overflows"))?;
        let max_positions = rows;
        let base = base as f32;
        let inv: Vec<f32> = (0..half)
            .map(|i| 1.0 / base.powf((2 * i) as f32 / head_dim as f32))
            .collect();
        let mut cos = Vec::with_capacity(len);
        let mut sin = Vec::with_capacity(len);
        for p in 0..max_positions {
            for f in &inv {
                let angle = p as f32 * f;
                cos.push(angle.cos());
                sin.push(angle.sin());
            }
        }
        let table = |v| Tensor::from_vec(v, (max_positions, half), &Device::Cpu);
        Ok(Self {
            cos: table(cos).map_err(candle_err)?,
            sin: table(sin).map_err(candle_err)?,
        })
    }

    /// Applies rotate-half `RoPE` to `x` (`[batch, heads, seq, head_dim]`).
    fn apply(&self, x: &Tensor) -> candle_core::Result<Tensor> {
        let seq = x.dim(2)?;
        let cos = self.cos.narrow(0, 0, seq)?;
        let sin = self.sin.narrow(0, 0, seq)?;
        candle_nn::rotary_emb::rope(&x.contiguous()?, &cos, &sin)
    }
}

#[derive(Debug, Clone)]
struct Layer {
    sliding: bool,
    input_norm: RmsNorm,
    post_attn_norm: RmsNorm,
    pre_ff_norm: RmsNorm,
    post_ff_norm: RmsNorm,
    q: Linear,
    k: Linear,
    v: Linear,
    o: Linear,
    q_norm: RmsNorm,
    k_norm: RmsNorm,
    gate: Linear,
    up: Linear,
    down: Linear,
}

/// The loaded network: encoder, pooling and Dense head.
#[derive(Debug, Clone)]
pub(super) struct Model {
    arch: Arch,
    embed: Tensor,
    embed_scale: f64,
    layers: Vec<Layer>,
    norm: RmsNorm,
    rope_global: Rope,
    rope_local: Rope,
    dense: [Linear; 2],
    out_dim: usize,
}

/// The verified bytes of the model files a [`Model`] is built from.
pub(super) struct ModelBytes<'a> {
    pub(super) weights: &'a [u8],
    pub(super) pooling: &'a [u8],
    pub(super) dense1_config: &'a [u8],
    pub(super) dense1_weights: &'a [u8],
    pub(super) dense2_config: &'a [u8],
    pub(super) dense2_weights: &'a [u8],
}

impl Model {
    /// Builds the network from verified bytes and the already parsed `arch` (from the same
    /// `config.json` bytes); every config value and tensor is checked. Position tables are built
    /// for `max_tokens` positions only (the effective limit, at most `arch.max_positions`).
    #[allow(clippy::many_single_char_names)] // h, w, b, … mirror the tensor names
    pub(super) fn load(
        b: &ModelBytes<'_>,
        arch: Arch,
        max_tokens: usize,
    ) -> Result<Self, EmbedError> {
        use super::{
            DENSE1_CONFIG_FILE, DENSE1_WEIGHTS_FILE, DENSE2_CONFIG_FILE, DENSE2_WEIGHTS_FILE,
            POOLING_FILE, WEIGHTS_FILE,
        };
        if max_tokens == 0 || max_tokens > arch.max_positions {
            return Err(EmbedError::backend(
                "max_tokens must be between 1 and the model's maximum",
            ));
        }
        check_pooling(b.pooling, POOLING_FILE, arch.hidden)?;
        let d1 = dense_shape(b.dense1_config, DENSE1_CONFIG_FILE)?;
        let d2 = dense_shape(b.dense2_config, DENSE2_CONFIG_FILE)?;
        if d1.0 != arch.hidden {
            return Err(unsupported(
                DENSE1_CONFIG_FILE,
                "`in_features` differs from the encoder's hidden size",
            ));
        }
        if d2.0 != d1.1 {
            return Err(unsupported(
                DENSE2_CONFIG_FILE,
                "`in_features` differs from the first Dense layer's `out_features`",
            ));
        }

        let mut w = Tensors {
            file: WEIGHTS_FILE,
            map: tensors(b.weights, WEIGHTS_FILE)?,
        };
        let (h, hd, eps) = (arch.hidden, arch.head_dim, arch.eps);
        let embed = w.take("embed_tokens.weight", &[arch.vocab, h])?;
        let norm = RmsNorm::new(&w.take("norm.weight", &[h])?, eps)?;
        let mut layers = Vec::with_capacity(arch.layers);
        for (i, &sliding) in arch.sliding.iter().enumerate() {
            let p = |name: &str| format!("layers.{i}.{name}.weight");
            let mut lin = |name: &str, out: usize, inp: usize| {
                w.take(&p(name), &[out, inp]).map(|t| Linear::new(t, None))
            };
            let q = lin("self_attn.q_proj", arch.q_width, h)?;
            let k = lin("self_attn.k_proj", arch.kv_width, h)?;
            let v = lin("self_attn.v_proj", arch.kv_width, h)?;
            let o = lin("self_attn.o_proj", h, arch.q_width)?;
            let gate = lin("mlp.gate_proj", arch.intermediate, h)?;
            let up = lin("mlp.up_proj", arch.intermediate, h)?;
            let down = lin("mlp.down_proj", h, arch.intermediate)?;
            let mut rms = |name: &str, dim: usize| RmsNorm::new(&w.take(&p(name), &[dim])?, eps);
            layers.push(Layer {
                sliding,
                input_norm: rms("input_layernorm", h)?,
                post_attn_norm: rms("post_attention_layernorm", h)?,
                pre_ff_norm: rms("pre_feedforward_layernorm", h)?,
                post_ff_norm: rms("post_feedforward_layernorm", h)?,
                q_norm: rms("self_attn.q_norm", hd)?,
                k_norm: rms("self_attn.k_norm", hd)?,
                q,
                k,
                v,
                o,
                gate,
                up,
                down,
            });
        }
        w.finish()?;

        let dense = |file: &str, bytes: &[u8], (inp, out): (usize, usize)| {
            let mut t = Tensors {
                file,
                map: tensors(bytes, file)?,
            };
            let weight = t.take("linear.weight", &[out, inp])?;
            t.finish()?;
            Ok::<_, EmbedError>(Linear::new(weight, None))
        };
        let dense = [
            dense(DENSE1_WEIGHTS_FILE, b.dense1_weights, d1)?,
            dense(DENSE2_WEIGHTS_FILE, b.dense2_weights, d2)?,
        ];
        #[allow(clippy::cast_precision_loss)] // hidden sizes are small
        let embed_scale = f64::from((h as f32).sqrt());
        Ok(Self {
            rope_global: Rope::new(arch.rope_global, hd, max_tokens)?,
            rope_local: Rope::new(arch.rope_local, hd, max_tokens)?,
            embed,
            embed_scale,
            layers,
            norm,
            dense,
            out_dim: d2.1,
            arch,
        })
    }

    pub(super) fn arch(&self) -> &Arch {
        &self.arch
    }

    /// Width of the head's output (768 for v1).
    pub(super) fn out_dim(&self) -> usize {
        self.out_dim
    }

    /// Additive key-padding mask of each row, `[batch, 1, 1, seq]`: 0 for a real token,
    /// [`MASKED`] for padding.
    fn padding_mask(mask: &[u8], batch: usize, seq: usize) -> candle_core::Result<Tensor> {
        let v: Vec<f32> = mask
            .iter()
            .map(|&m| if m == 0 { MASKED } else { 0.0 })
            .collect();
        Tensor::from_vec(v, (batch, 1, 1, seq), &Device::Cpu)
    }

    /// Additive sliding-window mask `[1, 1, seq, seq]`: [`MASKED`] where
    /// `abs(q - k) >= window`, or `None` when the whole sequence fits the window.
    fn window_mask(&self, seq: usize) -> candle_core::Result<Option<Tensor>> {
        if seq <= self.arch.window {
            return Ok(None);
        }
        let mut v = vec![0.0_f32; seq * seq];
        for q in 0..seq {
            for k in 0..seq {
                if q.abs_diff(k) >= self.arch.window {
                    v[q * seq + k] = MASKED;
                }
            }
        }
        Tensor::from_vec(v, (1, 1, seq, seq), &Device::Cpu).map(Some)
    }

    /// The encoder's hidden states `[batch, seq, hidden]` for right-padded `ids`
    /// (`[batch, seq]`, row-major) with `mask` 1 for real tokens. With `trace`, also every
    /// intermediate state: the scaled embeddings, each layer's output, then the final norm.
    ///
    /// Attention runs one batch row at a time, so its scratch is about
    /// `(2 × heads + 1) × seq² × 4` bytes (two `heads × seq²` score tensors
    /// live at once, plus the window mask) whatever the batch size (see
    /// [`super::GemmaConfig::max_batch_tokens`]).
    pub(super) fn encode(
        &self,
        ids: &[u32],
        mask: &[u8],
        batch: usize,
        seq: usize,
        mut trace: Option<&mut Vec<Tensor>>,
    ) -> candle_core::Result<Tensor> {
        let a = &self.arch;
        let ids_t = Tensor::from_slice(ids, batch * seq, &Device::Cpu)?;
        let mut x = self
            .embed
            .index_select(&ids_t, 0)?
            .reshape((batch, seq, a.hidden))?
            .affine(self.embed_scale, 0.0)?;
        let padding = Self::padding_mask(mask, batch, seq)?;
        let window = if a.sliding.iter().any(|&s| s) {
            self.window_mask(seq)?
        } else {
            None
        };
        if let Some(t) = trace.as_deref_mut() {
            t.push(x.clone());
        }
        for layer in &self.layers {
            let (rope, window) = if layer.sliding {
                (&self.rope_local, window.as_ref())
            } else {
                (&self.rope_global, None)
            };
            let residual = x.clone();
            let hx = layer.input_norm.forward(&x)?;
            let attn = self.attention(layer, &hx, rope, &padding, window, batch, seq)?;
            x = (layer.post_attn_norm.forward(&attn)? + residual)?;
            let residual = x.clone();
            let hx = layer.pre_ff_norm.forward(&x)?;
            let ff = layer
                .down
                .forward(&(layer.gate.forward(&hx)?.gelu()? * layer.up.forward(&hx)?)?)?;
            x = (layer.post_ff_norm.forward(&ff)? + residual)?;
            if let Some(t) = trace.as_deref_mut() {
                t.push(x.clone());
            }
        }
        let out = self.norm.forward(&x)?;
        if let Some(t) = trace {
            t.push(out.clone());
        }
        Ok(out)
    }

    /// Self-attention of one layer. Scores and softmax are computed one batch row at a time,
    /// which bounds the quadratic scratch to one row's `heads × seq × seq` (spec Bounds).
    #[allow(clippy::many_single_char_names, clippy::too_many_arguments)] // q, k, v, o
    fn attention(
        &self,
        layer: &Layer,
        x: &Tensor,
        rope: &Rope,
        padding: &Tensor,
        window: Option<&Tensor>,
        batch: usize,
        seq: usize,
    ) -> candle_core::Result<Tensor> {
        let a = &self.arch;
        // q_norm/k_norm on `[batch, seq, heads, head_dim]` (contiguous), then heads first.
        let heads_first = |t: Tensor, heads: usize, norm: Option<&RmsNorm>| {
            let t = t.reshape((batch, seq, heads, a.head_dim))?;
            let t = match norm {
                Some(n) => n.forward(&t)?,
                None => t,
            };
            t.transpose(1, 2)
        };
        let q = heads_first(layer.q.forward(x)?, a.heads, Some(&layer.q_norm))?;
        let k = heads_first(layer.k.forward(x)?, a.kv_heads, Some(&layer.k_norm))?;
        let v = heads_first(layer.v.forward(x)?, a.kv_heads, None)?;
        // Scaled before the scores matmul: the scale touches `seq × head_dim`, not `seq²`.
        let q = (rope.apply(&q)? * a.query_scale)?;
        let k = rope.apply(&k)?;
        let groups = a.heads / a.kv_heads;
        let repeat = |t: Tensor| -> candle_core::Result<Tensor> {
            if groups == 1 {
                return t.contiguous();
            }
            // [b, kv, s, d] -> [b, kv, groups, s, d] -> [b, heads, s, d]
            t.unsqueeze(2)?
                .expand((batch, a.kv_heads, groups, seq, a.head_dim))?
                .reshape((batch, a.heads, seq, a.head_dim))
        };
        let (k, v) = (repeat(k)?, repeat(v.contiguous()?)?);
        let kt = k.t()?.contiguous()?;
        let mut rows = Vec::with_capacity(batch);
        for b in 0..batch {
            let mut scores = q
                .narrow(0, b, 1)?
                .contiguous()?
                .matmul(&kt.narrow(0, b, 1)?)?
                .broadcast_add(&padding.narrow(0, b, 1)?)?;
            if let Some(w) = window {
                scores = scores.broadcast_add(w)?;
            }
            let probs = candle_nn::ops::softmax_last_dim(&scores)?;
            drop(scores);
            rows.push(probs.matmul(&v.narrow(0, b, 1)?)?);
        }
        let out = Tensor::cat(&rows, 0)?;
        layer
            .o
            .forward(&out.transpose(1, 2)?.reshape((batch, seq, a.q_width))?)
    }

    /// Mean of the hidden states over the real tokens of each row (prompt included), then the
    /// two Dense layers: `[batch, out_dim]`, not normalised.
    pub(super) fn pool_and_project(
        &self,
        hidden: &Tensor,
        mask: &[u8],
        batch: usize,
        seq: usize,
    ) -> candle_core::Result<Tensor> {
        let m: Vec<f32> = mask.iter().map(|&x| f32::from(x)).collect();
        let m = Tensor::from_vec(m, (batch, seq, 1), &Device::Cpu)?;
        let sum = hidden.broadcast_mul(&m)?.sum(1)?;
        let count = m.sum(1)?.clamp(1e-9, f64::INFINITY)?;
        let pooled = sum.broadcast_div(&count)?;
        self.dense[1].forward(&self.dense[0].forward(&pooled)?)
    }
}
