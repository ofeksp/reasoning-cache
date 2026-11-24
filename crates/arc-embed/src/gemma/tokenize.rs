//! `tokenizer.json` handling for the EmbeddingGemma backend (D21).
//!
//! `kitoken` tokenizes the text. It reads the `TemplateProcessing` post-processor but
//! does not insert its special tokens (and for a pair template only exposes
//! sub-sequence positions), so the single-sequence template and the pad token are read
//! here from the same JSON bytes.

use serde_json::Value;

use super::load::backend_err;
use crate::embedder::EmbedError;

/// Input is cut to `room * MAX_BYTES_PER_TOKEN` bytes (on a char boundary) before
/// encoding, so a huge text costs about `max_tokens` tokens of work. This is a
/// budget, not a guarantee: non-Latin text with long vocabulary pieces (more than 8
/// bytes per token) may be cut before `max_tokens`. A larger factor would raise the
/// per-text memory and CPU ceiling.
const MAX_BYTES_PER_TOKEN: usize = 8;

/// The only special-token kinds `encode` turns into their ids: kitoken's `Priority`, which the
/// `tokenizers` converter gives the added tokens *not* marked `special`. Control and unknown
/// kinds (every `special` added token) are plain text (D21). Passed explicitly rather than as
/// `false`, whose meaning depends on the converter's metadata.
const ENCODED_SPECIALS: &[kitoken::SpecialTokenKind] = &[kitoken::SpecialTokenKind::Priority];

/// Token ids and attention mask, both row-major `[batch, seq]` and right-padded.
#[derive(Debug, PartialEq)]
pub(super) struct Tokens {
    pub(super) ids: Vec<i64>,
    pub(super) mask: Vec<i64>,
    pub(super) batch: usize,
    pub(super) seq: usize,
}

/// A Hugging Face `tokenizer.json` tokenizer plus its single-sequence template.
#[derive(Debug)]
pub(super) struct TextTokenizer {
    inner: kitoken::Kitoken,
    /// Special tokens before and after the text (Gemma: `<bos>` … `<eos>`).
    start: Vec<i64>,
    end: Vec<i64>,
    pad: i64,
    /// One more than the largest token id the tokenizer can produce (model vocabulary,
    /// non-special added tokens, the unknown token, template and pad ids); the embedding table
    /// must have at least this many rows.
    id_bound: usize,
    /// Maximum tokens per text, specials included.
    max_tokens: usize,
}

impl TextTokenizer {
    /// Parses `tokenizer.json` bytes.
    pub(super) fn from_json(json: &[u8], max_tokens: usize) -> Result<Self, EmbedError> {
        let value: Value = serde_json::from_slice(json)
            .map_err(|e| backend_err("tokenizer.json is not JSON", e))?;
        let (start, end) = template(value.get("post_processor").unwrap_or(&Value::Null))
            .map_err(EmbedError::backend)?;
        let pad = pad_id(&value).map_err(EmbedError::backend)?;
        let id_bound = id_bound(&value, start.iter().chain(&end).chain([&pad]))
            .map_err(EmbedError::backend)?;
        if max_tokens <= start.len() + end.len() {
            return Err(EmbedError::backend(format!(
                "max_tokens {max_tokens} leaves no room for text"
            )));
        }
        let mut definition = kitoken::Definition::from_tokenizers_slice(json)
            .map_err(|e| backend_err("cannot convert tokenizer.json", e))?;
        // D21: a literal special-token string (`<bos>`, `<eos>`, `<pad>`, `<unk>`,
        // `<start_of_turn>`, ...) is plain text. kitoken would still cut the text at it
        // ("extract") before the BPE, so a preceding space could not merge with `<` (` <` is one
        // Gemma token): ids would differ from Hugging Face's `encode_special_tokens = True`. Not
        // extracting the control- and unknown-kind specials (which `encode` never emits from
        // their literal text; the unknown id still comes from the unknown-piece fallback) leaves
        // the text whole, as HF does (M5/01b). Non-special added tokens (`Priority`) stay single
        // tokens on both sides.
        for special in &mut definition.specials {
            if !ENCODED_SPECIALS.contains(&special.kind) {
                special.extract = false;
            }
        }
        let inner = kitoken::Kitoken::from_definition(definition)
            .map_err(|e| backend_err("cannot load tokenizer", e))?;
        Ok(Self {
            inner,
            start,
            end,
            pad,
            id_bound,
            max_tokens,
        })
    }

    /// One more than the largest token id this tokenizer can produce.
    pub(super) fn id_bound(&self) -> usize {
        self.id_bound
    }

    /// [`TextTokenizer::encode`] then [`TextTokenizer::pad`] (tests only).
    #[cfg(test)]
    pub(super) fn tokenize(&self, inputs: &[String]) -> Result<Tokens, EmbedError> {
        let rows = self.encode(inputs)?;
        Ok(self.pad(&rows.iter().collect::<Vec<_>>()))
    }

    /// Tokens left for the text after the special tokens (`from_json` keeps it >= 1).
    fn room(&self) -> usize {
        self.max_tokens - self.start.len() - self.end.len()
    }

    /// The input byte cap: [`TextTokenizer::encode`] cuts each input to this many
    /// bytes (on a char boundary) before encoding.
    pub(super) fn max_input_bytes(&self) -> usize {
        self.room().saturating_mul(MAX_BYTES_PER_TOKEN)
    }

    /// Tokenizes each input as `start + text + end`, truncating the text (never the
    /// specials) to fit `max_tokens`. Special-token strings inside the input are
    /// encoded as plain text (D21).
    pub(super) fn encode(&self, inputs: &[String]) -> Result<Vec<Vec<i64>>, EmbedError> {
        let room = self.room();
        let max_bytes = self.max_input_bytes();
        inputs
            .iter()
            .map(|text| {
                let capped = &text[..text.floor_char_boundary(max_bytes)];
                // The tokenizer's error may quote the input, so it is not passed on.
                let ids = self.inner.encode(capped, ENCODED_SPECIALS).map_err(|_| {
                    EmbedError::backend(format!("tokenizing {} texts failed", inputs.len()))
                })?;
                let body = ids.into_iter().take(room).map(i64::from);
                Ok(self
                    .start
                    .iter()
                    .copied()
                    .chain(body)
                    .chain(self.end.iter().copied())
                    .collect())
            })
            .collect()
    }

    /// Right-pads `rows` to the longest with the pad id; the mask marks real tokens.
    pub(super) fn pad(&self, rows: &[&Vec<i64>]) -> Tokens {
        let batch = rows.len();
        let seq = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
        let mut ids = vec![self.pad; batch * seq];
        let mut mask = vec![0_i64; batch * seq];
        for (r, row) in rows.iter().enumerate() {
            ids[r * seq..r * seq + row.len()].copy_from_slice(row);
            mask[r * seq..r * seq + row.len()].fill(1);
        }
        Tokens {
            ids,
            mask,
            batch,
            seq,
        }
    }
}

/// The special token ids a post-processor puts before and after a single sequence.
fn template(post: &Value) -> Result<(Vec<i64>, Vec<i64>), String> {
    let kind = post.get("type").and_then(Value::as_str);
    match kind {
        None if post.is_null() => Ok((Vec::new(), Vec::new())),
        Some("ByteLevel") => Ok((Vec::new(), Vec::new())),
        Some("Sequence") => {
            let mut found = (Vec::new(), Vec::new());
            for p in post
                .get("processors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (s, e) = template(p)?;
                if !(s.is_empty() && e.is_empty()) {
                    if !(found.0.is_empty() && found.1.is_empty()) {
                        return Err("more than one post-processor adds special tokens".into());
                    }
                    found = (s, e);
                }
            }
            Ok(found)
        }
        Some("TemplateProcessing") => template_processing(post),
        _ => Err(format!("unsupported tokenizer post_processor {kind:?}")),
    }
}

/// Reads `single` of a `TemplateProcessing` post-processor: exactly one `$A` sequence,
/// special tokens resolved through `special_tokens`.
fn template_processing(post: &Value) -> Result<(Vec<i64>, Vec<i64>), String> {
    let pieces = post
        .get("single")
        .and_then(Value::as_array)
        .ok_or("TemplateProcessing has no `single` template")?;
    let (mut start, mut end, mut seen) = (Vec::new(), Vec::new(), false);
    for piece in pieces {
        if piece.get("Sequence").is_some() {
            if seen {
                return Err("single template has more than one sequence".into());
            }
            seen = true;
        } else if let Some(name) = piece.pointer("/SpecialToken/id").and_then(Value::as_str) {
            let ids = post
                .pointer(&format!(
                    "/special_tokens/{}/ids",
                    name.replace('~', "~0").replace('/', "~1")
                ))
                .and_then(Value::as_array)
                .filter(|ids| !ids.is_empty())
                .ok_or_else(|| format!("template special token {name:?} has no ids"))?;
            for id in ids {
                let id = id.as_i64().ok_or_else(|| format!("bad id for {name:?}"))?;
                if seen { &mut end } else { &mut start }.push(id);
            }
        } else {
            return Err("unsupported piece in single template".into());
        }
    }
    if seen {
        Ok((start, end))
    } else {
        Err("single template has no sequence".into())
    }
}

/// One more than the largest id the tokenizer can produce: the model vocabulary (a
/// `{piece: id}` map, or a list whose index is the id), the non-special added tokens, and
/// `extra` (template and pad ids), and the model's unknown token (`model.unk_token`), which
/// `encode` emits for a piece it cannot encode. Other special added tokens are left out: `encode`
/// never produces them from text (D21: literal special-token strings are plain text), only the
/// template and pad ids, which `extra` covers. v1's `tokenizer.json` lists the special `<image_soft_token>`
/// at id 262144, one past its 262,144-row embedding table (M5/01b). Negative ids are an error.
fn id_bound<'a>(tokenizer: &Value, extra: impl Iterator<Item = &'a i64>) -> Result<usize, String> {
    let bad = || "tokenizer has a negative or oversized token id".to_owned();
    let mut bound = match tokenizer.pointer("/model/vocab") {
        Some(Value::Object(map)) => {
            let mut max = 0_usize;
            for id in map.values() {
                let id = id
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(bad)?;
                max = max.max(id.saturating_add(1));
            }
            max
        }
        Some(Value::Array(list)) => list.len(),
        _ => return Err("tokenizer.json has no model vocabulary".to_owned()),
    };
    // The unknown token is emitted by `encode` (kitoken's unknown fallback); if it is only an
    // added token, the loop below counts it even though it is special.
    let unk = tokenizer
        .pointer("/model/unk_token")
        .and_then(Value::as_str);
    for token in tokenizer
        .get("added_tokens")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = token
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .ok_or_else(bad)?;
        let is_unk = unk.is_some() && token.get("content").and_then(Value::as_str) == unk;
        if token.get("special").and_then(Value::as_bool) == Some(true) && !is_unk {
            continue;
        }
        bound = bound.max(id.saturating_add(1));
    }
    for &id in extra {
        let id = usize::try_from(id).map_err(|_| bad())?;
        bound = bound.max(id.saturating_add(1));
    }
    Ok(bound)
}

/// The pad id: `padding.pad_id` if set, else the added token `<pad>`.
fn pad_id(tokenizer: &Value) -> Result<i64, String> {
    if let Some(id) = tokenizer.pointer("/padding/pad_id").and_then(Value::as_i64) {
        return Ok(id);
    }
    tokenizer
        .get("added_tokens")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|t| t.get("content").and_then(Value::as_str) == Some("<pad>"))
        .and_then(|t| t.get("id").and_then(Value::as_i64))
        .ok_or_else(|| "tokenizer has no pad token (padding.pad_id or <pad>)".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both vocabulary shapes: a `{piece: id}` map (BPE) and a `[[piece, score], ...]` list
    /// (Unigram, where the index is the id); added tokens and template ids raise the bound.
    #[test]
    fn id_bound_reads_map_and_list_vocabularies() {
        let none: [i64; 0] = [];
        let map = serde_json::json!({"model": {"vocab": {"a": 0, "b": 7}}});
        assert_eq!(id_bound(&map, none.iter()), Ok(8));
        let list = serde_json::json!({"model": {"vocab": [["a", 0.0], ["b", -1.0], ["c", -2.0]]}});
        assert_eq!(id_bound(&list, none.iter()), Ok(3));
        let added = serde_json::json!({"model": {"vocab": [["a", 0.0]]},
                                       "added_tokens": [{"id": 9, "content": "<x>"}]});
        assert_eq!(id_bound(&added, none.iter()), Ok(10));
        // A special added token (like v1's `<image_soft_token>` past the table) does not count,
        // unless the template or pad uses its id; an explicit non-special one does.
        let special = serde_json::json!({"model": {"vocab": [["a", 0.0]]}, "added_tokens": [
            {"id": 9, "content": "<img>", "special": true},
            {"id": 4, "content": "<x>", "special": false}]});
        assert_eq!(id_bound(&special, none.iter()), Ok(5));
        assert_eq!(id_bound(&special, [9_i64].iter()), Ok(10));
        // The unknown token counts even when it is a special added token only (tests m2).
        let unk = serde_json::json!({"model": {"vocab": [["a", 0.0]], "unk_token": "<unk>"},
            "added_tokens": [{"id": 16, "content": "<unk>", "special": true},
                             {"id": 20, "content": "<img>", "special": true}]});
        assert_eq!(id_bound(&unk, none.iter()), Ok(17));
        assert_eq!(id_bound(&list, [11_i64].iter()), Ok(12));
        assert!(id_bound(&list, [-1_i64].iter()).is_err());
        assert!(id_bound(&serde_json::json!({"model": {}}), none.iter()).is_err());
        let negative = serde_json::json!({"model": {"vocab": {"a": -3}}});
        assert!(id_bound(&negative, none.iter()).is_err());
    }
}
