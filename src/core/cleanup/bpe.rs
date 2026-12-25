//! Pure-`std` byte-level BPE tokenizer (`tokenizer.json`). NFC normalization is deferred (no extra crate).
//! Ported from Hex `src/dictation/cleanup/v2/bpe.rs` @b39767204, MIT; see `THIRD_PARTY_NOTICES.md`.

use serde_json::Value;
use std::{cmp::Reverse, collections::HashMap, ops::Range};

const CONTRACTIONS: [&str; 7] = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"];

pub struct Bpe {
    merges: HashMap<(u32, u32), (u32, u32)>,
    bytes: [Option<u32>; 256],
    added: Vec<(String, u32)>,
    pub cls: u32,
    pub sep: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    pub words: Range<usize>,
    pub input_ids: Vec<i32>,
    pub first: Vec<usize>,
}

fn byte_chars() -> [char; 256] {
    let mut next = 256_u32;
    std::array::from_fn(|i| match i as u8 {
        b @ (b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF) => char::from(b),
        _ => {
            next += 1;
            char::from_u32(next - 1).unwrap_or('\0')
        }
    })
}

fn next_piece(rest: &str) -> &str {
    if let Some(p) = CONTRACTIONS.iter().find(|p| rest.starts_with(*p)) {
        return &rest[..p.len()];
    }
    let (lead, body) = rest.strip_prefix(' ').map_or((0, rest), |a| (1, a));
    let Some(c) = body.chars().next() else {
        return rest;
    };
    if c.is_whitespace() {
        let end = rest.find(|x: char| !x.is_whitespace());
        return &rest[..end.unwrap_or(rest.len())];
    }
    let end = if c.is_alphabetic() {
        body.find(|x: char| !x.is_alphabetic())
    } else if c.is_numeric() {
        body.find(|x: char| !x.is_numeric())
    } else {
        body.find(|x: char| x.is_whitespace() || x.is_alphabetic() || x.is_numeric())
    };
    &rest[..lead + end.unwrap_or(body.len())]
}

fn find_id(added: &[(String, u32)], token: &str) -> Result<u32, String> {
    added
        .iter()
        .find(|(c, _)| c == token)
        .map(|&(_, id)| id)
        .ok_or_else(|| format!("tokenizer lacks special token {token}"))
}

impl Bpe {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let mut file: Value = serde_json::from_str(json).map_err(|e| format!("tokenizer: {e}"))?;
        if file["model"]["type"].as_str() != Some("BPE") {
            return Err("unsupported tokenizer model".into());
        }
        if !matches!(file.get("normalizer"), None | Some(Value::Null))
            && file["normalizer"]["type"].as_str() != Some("NFC")
        {
            return Err("unsupported tokenizer normalizer".into());
        }
        let pre = &file["pre_tokenizer"];
        let p_ok = |k, want| pre.get(k).is_some_and(|v| v.as_bool() != Some(want));
        if pre["type"].as_str() != Some("ByteLevel")
            || p_ok("add_prefix_space", false)
            || p_ok("use_regex", true)
        {
            return Err("unsupported tokenizer pre-tokenizer".into());
        }
        let vocab: HashMap<String, u32> = serde_json::from_value(file["model"]["vocab"].take())
            .map_err(|e| format!("tokenizer vocab: {e}"))?;
        if vocab.values().any(|&id| i32::try_from(id).is_err()) {
            return Err("tokenizer id exceeds i32::MAX".into());
        }
        let chars = byte_chars();
        let bytes = std::array::from_fn(|b| vocab.get(&chars[b].to_string()).copied());
        if !(0..0x80).all(|b| bytes[b].is_some()) {
            return Err("tokenizer missing ASCII byte".into());
        }
        let Some(raw) = file["model"]["merges"].as_array() else {
            return Err("tokenizer missing merges".into());
        };
        let mut merges = HashMap::with_capacity(raw.len());
        for (rank, entry) in raw.iter().enumerate() {
            let pair = match entry {
                Value::Array(p) if p.len() == 2 => match (p[0].as_str(), p[1].as_str()) {
                    (Some(l), Some(r)) => Some((l, r)),
                    _ => return Err("invalid merge entry".into()),
                },
                Value::String(s) => s.split_once(' '),
                _ => return Err("invalid merge entry".into()),
            };
            let Some((l, r)) = pair else { continue };
            if let (Some(&l), Some(&r), Some(&m)) =
                (vocab.get(l), vocab.get(r), vocab.get(&format!("{l}{r}")))
            {
                let rank = u32::try_from(rank).map_err(|_| "too many merges".to_owned())?;
                merges.entry((l, r)).or_insert((rank, m));
            }
        }
        let items: &[Value] = file
            .get("added_tokens")
            .map(|v| v.as_array().ok_or("added_tokens must be an array"))
            .transpose()?
            .map_or(&[][..], Vec::as_slice);
        let mut added = Vec::with_capacity(items.len());
        for item in items {
            let (Some(id), Some(content)) = (
                item["id"].as_u64().and_then(|v| i32::try_from(v).ok()),
                item["content"].as_str(),
            ) else {
                return Err("invalid added_tokens entry".into());
            };
            added.push((content.to_owned(), id as u32));
        }
        let (cls, sep) = (find_id(&added, "[CLS]")?, find_id(&added, "[SEP]")?);
        added.retain(|(c, _)| !c.trim().is_empty());
        added.sort_by_key(|(c, _)| Reverse(c.len()));
        Ok(Self {
            merges,
            bytes,
            added,
            cls,
            sep,
        })
    }

    pub fn word(&self, word: &str) -> Vec<u32> {
        let (mut ids, mut rest) = (Vec::new(), word);
        while let Some((at, c, id)) = self
            .added
            .iter()
            .filter_map(|(c, id)| rest.find(c.as_str()).map(|at| (at, c, *id)))
            .min_by_key(|(at, c, _)| (*at, Reverse(c.len())))
        {
            self.text(&rest[..at], &mut ids);
            ids.push(id);
            rest = &rest[at + c.len()..];
        }
        self.text(rest, &mut ids);
        ids
    }

    fn text(&self, mut text: &str, ids: &mut Vec<u32>) {
        while !text.is_empty() {
            let piece = next_piece(text);
            let mut syms: Vec<u32> = piece
                .bytes()
                .filter_map(|b| self.bytes[usize::from(b)])
                .collect();
            while let Some((_, at, merged)) = syms
                .windows(2)
                .enumerate()
                .filter_map(|(i, w)| self.merges.get(&(w[0], w[1])).map(|&(r, m)| (r, i, m)))
                .min()
            {
                syms[at] = merged;
                syms.remove(at + 1);
            }
            ids.extend(syms);
            text = &text[piece.len()..];
        }
    }

    pub fn overlapping<S: AsRef<str>>(
        &self,
        words: &[S],
        max_tokens: usize,
        prefix: &[i32],
        overlap: usize,
    ) -> Vec<Window> {
        let room = max_tokens.saturating_sub(2 + prefix.len()).max(1);
        let enc: Vec<Vec<u32>> = words
            .iter()
            .map(|w| self.word(w.as_ref()).into_iter().take(room).collect())
            .collect();
        let (mut windows, mut start) = (Vec::new(), 0);
        while start < words.len() {
            let (mut ids, mut first, mut end, mut used) =
                (vec![self.cls as i32], Vec::new(), start, 0);
            ids.extend_from_slice(prefix);
            while end < words.len() && used + enc[end].len() <= room {
                first.push(ids.len());
                ids.extend(enc[end].iter().map(|&id| id as i32));
                used += enc[end].len();
                end += 1;
            }
            ids.push(self.sep as i32);
            windows.push(Window {
                words: start..end,
                input_ids: ids,
                first,
            });
            if end == words.len() {
                break;
            }
            start = end
                .saturating_sub(overlap.min((end - start).saturating_sub(1)))
                .max(start + 1);
        }
        windows
    }

    pub fn prefix_id(&self, token: &str) -> Result<i32, String> {
        find_id(&self.added, token).map(|id| id as i32)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::core::cleanup::PREFIX_TOKENS;
    use serde_json::{Map, json};

    pub(in crate::core::cleanup) fn tiny(with_prefixes: bool) -> Bpe {
        Bpe::from_json(&tiny_json(false, with_prefixes)).unwrap()
    }

    fn tiny_json(prefix_space: bool, with_prefixes: bool) -> String {
        let mut vocab: Map<String, Value> = byte_chars()
            .iter()
            .enumerate()
            .map(|(id, ch)| (ch.to_string(), json!(id)))
            .collect();
        let mut added = vec![
            json!({"id": 260, "content": "[CLS]"}),
            json!({"id": 261, "content": "[SEP]"}),
            json!({"id": 262, "content": "[MASK]"}),
        ];
        for (offset, token) in ["he", "hel", "lo", "hello", "[CLS]", "[SEP]", "[MASK]"]
            .iter()
            .enumerate()
        {
            vocab.insert((*token).into(), json!(256 + offset));
        }
        if with_prefixes {
            for (offset, token) in PREFIX_TOKENS.iter().enumerate() {
                let id = 263 + offset;
                vocab.insert((*token).into(), json!(id));
                added.push(json!({"id": id, "content": token}));
            }
        }
        json!({
            "added_tokens": added,
            "normalizer": {"type": "NFC"},
            "pre_tokenizer": {
                "type": "ByteLevel",
                "add_prefix_space": prefix_space,
                "use_regex": true
            },
            "model": {
                "type": "BPE",
                "vocab": vocab,
                "merges": [["h", "e"], "he l", ["l", "o"], ["hel", "lo"]]
            },
        })
        .to_string()
    }

    fn word_span(window: &Window, local: usize) -> Option<Range<usize>> {
        let start = *window.first.get(local)?;
        let end = window
            .first
            .get(local + 1)
            .copied()
            .unwrap_or_else(|| window.input_ids.len().saturating_sub(1));
        Some(start..end)
    }

    #[test]
    fn merges_by_rank_splits_gpt2_and_falls_back_to_bytes() {
        let bpe = tiny(false);
        assert_eq!(bpe.word("hello"), [259]);
        assert_eq!(bpe.word("hel"), [257]);
        assert_eq!(bpe.word("helo"), [257, u32::from(b'o')]);
        assert_eq!(
            bpe.word("hello's,"),
            [259, u32::from(b'\''), u32::from(b's'), u32::from(b',')]
        );
        assert_eq!(bpe.word("é"), [0xC3, 0xA9]);
        assert_eq!(bpe.word("😀"), [0xF0, 0x9F, 0x98, 0x80]);
        assert_eq!(
            bpe.word("xyz"),
            [u32::from(b'x'), u32::from(b'y'), u32::from(b'z')]
        );
        assert_eq!(bpe.word("hello[MASK]lo"), [259, 262, 258]);
    }

    #[test]
    fn pre_tokenizer_splits_contractions_letters_digits_marks_and_spaces() {
        let split = |mut s: &str| {
            let mut out = Vec::new();
            while !s.is_empty() {
                let p = next_piece(s);
                out.push(p);
                s = &s[p.len()..];
            }
            out
        };
        assert_eq!(split("don't"), ["don", "'t"]);
        assert_eq!(split("I'LL"), ["I", "'", "LL"]);
        assert_eq!(split(" 's"), [" '", "s"]);
        assert_eq!(split("''s"), ["''", "s"]);
        assert_eq!(split("\tfoo"), ["\t", "foo"]);
        assert_eq!(split("a  42!"), ["a", "  ", "42", "!"]);
        assert_eq!(split(" "), [" "]);
    }

    #[test]
    fn overlapping_windows_track_word_to_token_spans_and_prefix_tokens() {
        let bpe = tiny(true);
        let prefix = [
            bpe.prefix_id("<asr:qwen3>").unwrap(),
            bpe.prefix_id("<style:prose>").unwrap(),
        ];
        assert_eq!(prefix, [263, 266]);
        let words = ["hello", "helo", "hello", "lo"];
        let windows = bpe.overlapping(&words, 7, &prefix, 1);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].words, 0..2);
        assert_eq!(windows[0].input_ids, [260, 263, 266, 259, 257, 111, 261]);
        assert_eq!(windows[0].first, [3, 4]);
        assert_eq!(word_span(&windows[0], 0), Some(3..4));
        assert_eq!(word_span(&windows[0], 1), Some(4..6));
        assert_eq!(word_span(&windows[0], 2), None);
        assert_eq!(windows[1].words, 1..3);
        assert_eq!(windows[1].input_ids, [260, 263, 266, 257, 111, 259, 261]);
        assert_eq!(windows[1].first, [3, 5]);
        assert_eq!(windows[2].words, 2..4);
        assert_eq!(windows[2].input_ids, [260, 263, 266, 259, 258, 261]);
        assert_eq!(windows[2].first, [3, 4]);
        assert!(bpe.overlapping::<&str>(&[], 512, &[], 0).is_empty());
        let long = bpe.overlapping(&["helohelohelo"], 5, &[], 0);
        assert_eq!(long[0].input_ids.len(), 5);
        let tight = bpe.overlapping(&["hello"], 3, &prefix, 0);
        assert_eq!(tight[0].input_ids, [260, 263, 266, 259, 261]);
    }

    #[test]
    fn rejects_malformed_or_unsupported_tokenizers_and_missing_prefixes() {
        let bare = tiny(false);
        for token in PREFIX_TOKENS {
            assert!(bare.prefix_id(token).is_err());
        }
        let full = tiny(true);
        for token in PREFIX_TOKENS {
            assert!(full.prefix_id(token).is_ok());
        }
        assert!(Bpe::from_json(&tiny_json(true, false)).is_err());
        assert!(Bpe::from_json("{}").is_err());
        assert!(Bpe::from_json("not json").is_err());
        let mut null_norm: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        null_norm["normalizer"] = Value::Null;
        assert!(Bpe::from_json(&null_norm.to_string()).is_ok());
        let mut bad_regex: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_regex["pre_tokenizer"]["use_regex"] = json!(false);
        assert!(Bpe::from_json(&bad_regex.to_string()).is_err());
        let mut bad_model: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_model["model"]["type"] = json!("WordPiece");
        assert!(Bpe::from_json(&bad_model.to_string()).is_err());
        let mut bad_norm: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_norm["normalizer"]["type"] = json!("NFKC");
        assert!(Bpe::from_json(&bad_norm.to_string()).is_err());
        let mut bad_merge: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_merge["model"]["merges"] = json!([123]);
        assert!(Bpe::from_json(&bad_merge.to_string()).is_err());
        let mut missing_ascii: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        missing_ascii["model"]["vocab"]
            .as_object_mut()
            .unwrap()
            .remove("a");
        assert!(Bpe::from_json(&missing_ascii.to_string()).is_err());
        let mut missing_cls: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        missing_cls["added_tokens"] = json!([{"id": 261, "content": "[SEP]"}]);
        assert!(Bpe::from_json(&missing_cls.to_string()).is_err());
        let mut huge_id: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        huge_id["model"]["vocab"]["he"] = json!(u32::MAX);
        assert!(Bpe::from_json(&huge_id.to_string()).is_err());
        let mut huge_added: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        huge_added["added_tokens"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": u32::MAX, "content": "<x>"}));
        assert!(Bpe::from_json(&huge_added.to_string()).is_err());
        let mut null_added: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        null_added["added_tokens"] = Value::Null;
        assert!(Bpe::from_json(&null_added.to_string()).is_err());
    }
}
