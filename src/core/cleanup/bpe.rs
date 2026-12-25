//! Pure-`std` byte-level BPE tokenizer (`tokenizer.json`). NFC normalization is omitted (no extra crate).
//! Ported from Hex `src/dictation/cleanup/v2/bpe.rs` @b39767204, MIT; see `THIRD_PARTY_NOTICES.md`.

use serde_json::Value;
use std::{cmp::Reverse, collections::HashMap, ops::Range};

const CONTRACTIONS: [&str; 7] = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"];

pub struct Bpe {
    #[cfg(test)]
    vocab: HashMap<String, u32>,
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
    let (mut chars, mut next) = (['\0'; 256], 256_u32);
    for b in 0..=255_u8 {
        chars[usize::from(b)] = if matches!(b, b'!'..=b'~' | 0xA1..=0xAC | 0xAE..=0xFF) {
            char::from(b)
        } else {
            let ch = char::from_u32(next).unwrap_or('\0');
            next += 1;
            ch
        };
    }
    chars
}

fn take_while(s: &str, pred: impl Fn(char) -> bool) -> usize {
    s.char_indices()
        .find(|&(_, c)| !pred(c))
        .map_or(s.len(), |(i, _)| i)
}

fn next_piece(rest: &str) -> &str {
    if let Some(p) = CONTRACTIONS.iter().find(|p| rest.starts_with(*p)) {
        return &rest[..p.len()];
    }
    let (lead, body) = rest.strip_prefix(' ').map_or((0, rest), |a| (1, a));
    let Some(c) = body.chars().next() else {
        return rest;
    };
    let len = if c.is_alphabetic() {
        lead + take_while(body, char::is_alphabetic)
    } else if c.is_numeric() {
        lead + take_while(body, char::is_numeric)
    } else if !c.is_whitespace() {
        lead + take_while(body, |x| {
            !x.is_whitespace() && !x.is_alphabetic() && !x.is_numeric()
        })
    } else {
        take_while(rest, char::is_whitespace)
    };
    &rest[..len]
}

fn parse_merge(entry: &Value) -> Result<Option<(&str, &str)>, String> {
    match entry {
        Value::Array(p) if p.len() == 2 => match (p[0].as_str(), p[1].as_str()) {
            (Some(l), Some(r)) => Ok(Some((l, r))),
            _ => Err("invalid merge entry".into()),
        },
        Value::String(s) => Ok(s.split_once(' ')),
        _ => Err("invalid merge entry".into()),
    }
}

impl Bpe {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let file: Value = serde_json::from_str(json).map_err(|e| format!("tokenizer: {e}"))?;
        let model = &file["model"];
        if model["type"].as_str() != Some("BPE") {
            return Err("unsupported tokenizer model".into());
        }
        if !matches!(file.get("normalizer"), None | Some(Value::Null))
            && file["normalizer"]["type"].as_str() != Some("NFC")
        {
            return Err("unsupported tokenizer normalizer".into());
        }
        let pre = &file["pre_tokenizer"];
        if pre["type"].as_str() != Some("ByteLevel")
            || pre
                .get("add_prefix_space")
                .is_some_and(|v| v.as_bool() != Some(false))
            || pre
                .get("use_regex")
                .is_some_and(|v| v.as_bool() != Some(true))
        {
            return Err("unsupported tokenizer pre-tokenizer".into());
        }
        let vocab: HashMap<String, u32> = serde_json::from_value(model["vocab"].clone())
            .map_err(|e| format!("tokenizer vocab: {e}"))?;
        let mut bytes = [None; 256];
        for (b, ch) in byte_chars().iter().enumerate() {
            bytes[b] = vocab.get(&ch.to_string()).copied();
        }
        if !(0..0x80).all(|b| bytes[b].is_some()) {
            return Err("tokenizer missing ASCII byte".into());
        }
        let raw_merges = model["merges"]
            .as_array()
            .ok_or_else(|| "tokenizer missing merges".to_owned())?;
        let mut merges = HashMap::with_capacity(raw_merges.len());
        for (rank, entry) in raw_merges.iter().enumerate() {
            let Some((l, r)) = parse_merge(entry)? else {
                continue;
            };
            if let (Some(&l), Some(&r), Some(&m)) =
                (vocab.get(l), vocab.get(r), vocab.get(&format!("{l}{r}")))
            {
                let rank = u32::try_from(rank).map_err(|_| "too many merges".to_owned())?;
                merges.entry((l, r)).or_insert((rank, m));
            }
        }
        let mut added = Vec::new();
        if let Some(list) = file.get("added_tokens") {
            let items = list
                .as_array()
                .ok_or_else(|| "added_tokens must be an array".to_owned())?;
            for item in items {
                let (Some(id), Some(content)) = (
                    item["id"].as_u64().and_then(|v| u32::try_from(v).ok()),
                    item["content"].as_str(),
                ) else {
                    return Err("invalid added_tokens entry".into());
                };
                added.push((content.to_owned(), id));
            }
        }
        let special = |n: &str| {
            added
                .iter()
                .find(|(c, _)| c == n)
                .map(|&(_, id)| id)
                .ok_or_else(|| format!("tokenizer lacks {n}"))
        };
        let (cls, sep) = (special("[CLS]")?, special("[SEP]")?);
        added.retain(|(c, _)| !c.trim().is_empty());
        added.sort_by_key(|(c, _)| Reverse(c.len()));
        Ok(Self {
            #[cfg(test)]
            vocab,
            merges,
            bytes,
            added,
            cls,
            sep,
        })
    }

    pub fn word(&self, word: &str) -> Vec<u32> {
        let (mut ids, mut rest) = (Vec::new(), word);
        while !rest.is_empty() {
            let found = self
                .added
                .iter()
                .filter_map(|(c, id)| rest.find(c.as_str()).map(|at| (at, c, *id)))
                .min_by_key(|(at, c, _)| (*at, Reverse(c.len())));
            let Some((at, c, id)) = found else {
                self.text(rest, &mut ids);
                break;
            };
            self.text(&rest[..at], &mut ids);
            ids.push(id);
            rest = &rest[at + c.len()..];
        }
        ids
    }

    fn text(&self, mut text: &str, ids: &mut Vec<u32>) {
        while !text.is_empty() {
            let p = next_piece(text);
            let mut syms: Vec<u32> = p
                .bytes()
                .filter_map(|b| self.bytes[usize::from(b)])
                .collect();
            while let Some((_, at, m)) = syms
                .windows(2)
                .enumerate()
                .filter_map(|(i, w)| self.merges.get(&(w[0], w[1])).map(|&(r, m)| (r, i, m)))
                .min()
            {
                syms[at] = m;
                syms.remove(at + 1);
            }
            ids.extend(syms);
            text = &text[p.len()..];
        }
    }

    #[cfg(test)]
    pub(crate) fn id(&self, token: &str) -> Option<u32> {
        self.vocab.get(token).copied()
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
        self.added
            .iter()
            .find(|(n, _)| n == token)
            .and_then(|(_, id)| i32::try_from(*id).ok())
            .ok_or_else(|| format!("tokenizer lacks special token {token}"))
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
        assert_eq!(bpe.id("hel"), Some(257));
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
        assert_eq!(split("a  42!"), ["a", "  ", "42", "!"]);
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
        let mut bad_model: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_model["model"]["type"] = json!("WordPiece");
        assert!(Bpe::from_json(&bad_model.to_string()).is_err());
        let mut bad_norm: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        bad_norm["normalizer"]["type"] = json!("NFKC");
        assert!(Bpe::from_json(&bad_norm.to_string()).is_err());
        let mut missing_ascii: Value = serde_json::from_str(&tiny_json(false, false)).unwrap();
        missing_ascii["model"]["vocab"]
            .as_object_mut()
            .unwrap()
            .remove("a");
        assert!(Bpe::from_json(&missing_ascii.to_string()).is_err());
    }
}
