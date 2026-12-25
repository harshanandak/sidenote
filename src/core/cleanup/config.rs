//! Schema-3 runtime config for `CleanupTaggerV3.1`.
//! Ported from Hex `src/dictation/cleanup/v2/v3/config.rs` @b39767204, MIT; see `THIRD_PARTY_NOTICES.md`.

use serde::Deserialize;
use std::collections::HashMap;

const HEAD_LABELS: [&str; 4] = [
    "action:KEEP B_OPENER I_OPENER S_FILLER B_FILLER I_FILLER E_FILLER S_RESTART B_RESTART I_RESTART E_RESTART B_REPARANDUM I_REPARANDUM B_CUE I_CUE",
    "punct_edit:KEEP_RAW STRIP_PUNCT SET_COMMA SET_PERIOD SET_QUESTION SET_EXCLAMATION SET_COLON SET_NEWLINE SET_BULLET",
    "case_edit:KEEP_RAW CAP_FIRST LOWER_FIRST ALL_CAPS",
    "span:O B_NUMBER I_NUMBER B_EMAIL I_EMAIL B_URL I_URL B_CODE I_CODE B_UNIT I_UNIT",
];

pub const WIDTHS: [usize; 5] = [15, 64, 64, 4, 11];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Asr {
    #[default]
    Qwen3,
    Parakeet,
    Apple,
}
impl Asr {
    pub fn name(self) -> &'static str {
        match self {
            Self::Qwen3 => "qwen3",
            Self::Parakeet => "parakeet",
            Self::Apple => "apple",
        }
    }
    pub fn punctuated(self) -> bool {
        !matches!(self, Self::Parakeet)
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub struct Decode {
    pub keep_bias: f64,
    pub min_span_prob: f64,
    pub min_punct_edit_prob: f64,
    pub min_nonseam_punct_edit_prob: f32,
    pub min_case_edit_prob: f64,
    pub delete_openers: bool,
    pub use_itn: bool,
}
impl Default for Decode {
    fn default() -> Self {
        Self {
            keep_bias: 0.2,
            min_span_prob: 0.5,
            min_punct_edit_prob: 0.95,
            min_nonseam_punct_edit_prob: 0.85,
            min_case_edit_prob: 0.95,
            delete_openers: false,
            use_itn: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CrfWeights<const N: usize> {
    pub start: Vec<f64>,
    pub end: Vec<f64>,
    pub trans: Vec<Vec<f64>>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct PairReadout {
    pub weight: Vec<Vec<f32>>,
    pub bias: Vec<f32>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Schema {
    pub heads: HashMap<String, Vec<String>>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    pub schema_version: u32,
    pub max_seq_len: usize,
    pub expected_folded_matmuls: usize,
    pub action_crf: CrfWeights<15>,
    pub punct_pair: PairReadout,
    #[serde(default)]
    pub prefix_tokens: bool,
    #[serde(default)]
    pub decode: Decode,
    #[serde(default)]
    pub decode_by_asr: HashMap<String, Decode>,
    pub schema: Schema,
}

impl<const N: usize> CrfWeights<N> {
    pub fn validate(&self) -> Result<(), String> {
        let ok = self.start.len() == N
            && self.end.len() == N
            && self.trans.len() == N
            && self.trans.iter().all(|r| r.len() == N);
        let fin = [&self.start, &self.end]
            .into_iter()
            .chain(&self.trans)
            .flatten()
            .all(|v| v.is_finite());
        (ok && fin)
            .then_some(())
            .ok_or_else(|| "invalid cleanup CRF dimensions or non-finite weights".into())
    }
}

impl Config {
    pub fn parse(json: &str) -> Result<Self, String> {
        let cfg: Self = serde_json::from_str(json).map_err(|e| format!("cleanup v3: {e}"))?;
        if cfg.schema_version != 3 || !(5..=512).contains(&cfg.max_seq_len) {
            return Err("cleanup v3 requires schema_version 3 and max_seq_len 5..512".into());
        }
        cfg.action_crf.validate()?;
        let p = &cfg.punct_pair;
        let fin = std::iter::once(&p.bias)
            .chain(&p.weight)
            .flatten()
            .all(|v| v.is_finite());
        if p.weight.len() != 9
            || p.bias.len() != 9
            || p.weight.iter().any(|r| r.len() != 131)
            || !fin
        {
            return Err("cleanup v3 punct_pair must have finite weight[9,131] and bias[9]".into());
        }
        for d in std::iter::once(&cfg.decode).chain(cfg.decode_by_asr.values()) {
            let probs = [
                d.min_span_prob,
                d.min_punct_edit_prob,
                d.min_case_edit_prob,
                d.min_nonseam_punct_edit_prob.into(),
            ];
            if !d.keep_bias.is_finite() || probs.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err("cleanup v3 thresholds must be finite probabilities".into());
            }
        }
        for spec in HEAD_LABELS {
            let (name, expected) = spec.split_once(':').expect("head spec has ':'");
            if !cfg
                .schema
                .heads
                .get(name)
                .is_some_and(|f| f.iter().map(String::as_str).eq(expected.split(' ')))
            {
                return Err(format!("cleanup v3 {name} labels do not match decoder"));
            }
        }
        Ok(cfg)
    }
    pub fn decode(&self, asr: Asr) -> Decode {
        self.decode_by_asr
            .get(asr.name())
            .copied()
            .unwrap_or(self.decode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cleanup::{PREFIX_TOKENS, bpe};
    use serde_json::{Value, json};

    fn fixture(prefix_tokens: bool) -> String {
        let heads: serde_json::Map<String, Value> = HEAD_LABELS
            .iter()
            .map(|spec| {
                let (k, v) = spec.split_once(':').unwrap();
                (k.to_owned(), json!(v.split(' ').collect::<Vec<_>>()))
            })
            .collect();
        json!({
            "schema_version": 3,
            "max_seq_len": 512,
            "expected_folded_matmuls": 45,
            "prefix_tokens": prefix_tokens,
            "action_crf": {
                "start": vec![0.0_f64; 15],
                "end": vec![0.0_f64; 15],
                "trans": vec![vec![0.0_f64; 15]; 15],
            },
            "punct_pair": {
                "weight": vec![vec![0.0_f32; 131]; 9],
                "bias": vec![0.0_f32; 9],
            },
            "decode": {
                "delete_openers": true,
                "min_punct_edit_prob": 0.5,
            },
            "decode_by_asr": {
                "parakeet": {
                    "min_punct_edit_prob": 0.75,
                },
            },
            "schema": { "heads": heads },
        })
        .to_string()
    }

    #[test]
    fn parses_valid_v3_config_defaults_and_asr_overrides() {
        let cfg = Config::parse(&fixture(true)).unwrap();
        assert_eq!(cfg.schema_version, 3);
        assert_eq!(cfg.max_seq_len, 512);
        assert_eq!(cfg.expected_folded_matmuls, 45);
        assert!(cfg.prefix_tokens);
        assert_eq!(WIDTHS, [15, 64, 64, 4, 11]);
        assert!(cfg.decode(Asr::Qwen3).delete_openers);
        assert!((cfg.decode(Asr::Qwen3).min_punct_edit_prob - 0.5).abs() < f64::EPSILON);
        assert!((cfg.decode(Asr::Parakeet).min_punct_edit_prob - 0.75).abs() < f64::EPSILON);
        assert!(
            (f64::from(cfg.decode(Asr::Apple).min_nonseam_punct_edit_prob) - 0.85).abs() < 1e-6
        );
        assert!(Asr::Qwen3.punctuated());
        assert!(Asr::Apple.punctuated());
        assert!(!Asr::Parakeet.punctuated());
        assert_eq!(
            serde_json::from_str::<Asr>("\"apple\"").unwrap(),
            Asr::Apple
        );
        assert!(serde_json::from_str::<Asr>("\"whisper\"").is_err());

        let mut bare: Value = serde_json::from_str(&fixture(false)).unwrap();
        for key in ["prefix_tokens", "decode", "decode_by_asr"] {
            bare.as_object_mut().unwrap().remove(key);
        }
        let def = Config::parse(&bare.to_string()).unwrap();
        assert!(!def.prefix_tokens);
        assert!(!def.decode.delete_openers);
        assert!(def.decode.use_itn);
        assert!((def.decode.keep_bias - 0.2).abs() < f64::EPSILON);
        assert!((def.decode.min_span_prob - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn validates_required_prefix_tokens_against_tokenizer() {
        let required = Config::parse(&fixture(true)).unwrap();
        let full = bpe::tests::tiny(true);
        let bare = bpe::tests::tiny(false);
        assert!(required.prefix_tokens);
        for token in PREFIX_TOKENS {
            assert!(full.prefix_id(token).is_ok());
            assert!(bare.prefix_id(token).is_err());
        }
    }

    #[test]
    fn rejects_malformed_json_bad_versions_dimensions_labels_and_thresholds() {
        assert!(Config::parse("not json").is_err());
        assert!(Config::parse("{}").is_err());
        for (from, to) in [
            ("\"schema_version\":3", "\"schema_version\":4"),
            ("\"max_seq_len\":512", "\"max_seq_len\":2"),
            ("\"max_seq_len\":512", "\"max_seq_len\":4"),
            ("\"max_seq_len\":512", "\"max_seq_len\":513"),
            ("B_OPENER", "DELETE_OPENER"),
            ("SET_COMMA", "COMMA"),
            ("CAP_FIRST", "TITLE"),
            ("B_CODE", "B_OTHER"),
        ] {
            assert!(Config::parse(&fixture(false).replace(from, to)).is_err());
        }
        let mut missing_head: Value = serde_json::from_str(&fixture(false)).unwrap();
        missing_head["schema"]["heads"]
            .as_object_mut()
            .unwrap()
            .remove("span");
        assert!(Config::parse(&missing_head.to_string()).is_err());

        let mut bad_pair: Value = serde_json::from_str(&fixture(false)).unwrap();
        bad_pair["punct_pair"]["weight"] = json!([[1.0]]);
        assert!(Config::parse(&bad_pair.to_string()).is_err());

        let mut bad_bias: Value = serde_json::from_str(&fixture(false)).unwrap();
        bad_bias["punct_pair"]["bias"] = json!([0.0]);
        assert!(Config::parse(&bad_bias.to_string()).is_err());

        let mut bad_crf: Value = serde_json::from_str(&fixture(false)).unwrap();
        bad_crf["action_crf"]["start"] = json!([0.0]);
        assert!(Config::parse(&bad_crf.to_string()).is_err());

        let mut bad_trans: Value = serde_json::from_str(&fixture(false)).unwrap();
        bad_trans["action_crf"]["trans"][0] = json!([0.0]);
        assert!(Config::parse(&bad_trans.to_string()).is_err());

        for bad in [1.5, -0.1] {
            let mut bad_prob: Value = serde_json::from_str(&fixture(false)).unwrap();
            bad_prob["decode"]["min_span_prob"] = json!(bad);
            assert!(Config::parse(&bad_prob.to_string()).is_err());
        }
        let mut bad_asr_prob: Value = serde_json::from_str(&fixture(false)).unwrap();
        bad_asr_prob["decode_by_asr"]["parakeet"]["min_case_edit_prob"] = json!(1.2);
        assert!(Config::parse(&bad_asr_prob.to_string()).is_err());
    }
}
