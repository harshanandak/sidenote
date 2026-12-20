use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt, str::FromStr};

pub const PERSONAL_NOTE_MAX_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct PersonalNoteId(String);

impl FromStr for PersonalNoteId {
    type Err = CodecError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let uuid = value
            .strip_prefix("personal:")
            .ok_or(CodecError::InvalidId)?;
        if uuid.len() != 36
            || !uuid.bytes().enumerate().all(|(i, byte)| match i {
                8 | 13 | 18 | 23 => byte == b'-',
                14 => byte == b'4',
                19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            })
        {
            return Err(CodecError::InvalidId);
        }
        Ok(Self(value.to_owned()))
    }
}

impl TryFrom<String> for PersonalNoteId {
    type Error = CodecError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl fmt::Display for PersonalNoteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalNote {
    pub version: u64,
    pub id: PersonalNoteId,
    pub title: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub revision: u64,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    #[serde(flatten)]
    pub kind: BlockKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockKind {
    Text {
        text: String,
    },
    Checklist {
        text: String,
        checked: bool,
    },
    Reference {
        target: String,
        caption: Option<String>,
    },
}

#[derive(Debug)]
pub enum CodecError {
    TooLarge,
    InvalidUtf8,
    Json(serde_json::Error),
    UnsupportedVersion(u64),
    InvalidId,
    DuplicateBlockId,
    InvalidReference,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("personal note exceeds 1 MiB"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8"),
            Self::Json(error) => error.fmt(f),
            Self::UnsupportedVersion(v) => write!(f, "unsupported personal note version {v}"),
            Self::InvalidId => f.write_str("invalid note or block ID"),
            Self::DuplicateBlockId => f.write_str("duplicate block ID"),
            Self::InvalidReference => f.write_str("invalid catalogue reference"),
        }
    }
}

impl std::error::Error for CodecError {}

fn validate(note: &PersonalNote) -> Result<(), CodecError> {
    if note.version != 1 {
        return Err(CodecError::UnsupportedVersion(note.version));
    }
    let mut ids = HashSet::new();
    for block in &note.blocks {
        if block.id.trim().is_empty() {
            return Err(CodecError::InvalidId);
        }
        if !ids.insert(&block.id) {
            return Err(CodecError::DuplicateBlockId);
        }
        if let BlockKind::Reference { target, .. } = &block.kind {
            if super::note_catalog::parse(target).is_none() {
                return Err(CodecError::InvalidReference);
            }
        }
    }
    Ok(())
}

pub fn try_encode(note: &PersonalNote) -> Result<Vec<u8>, CodecError> {
    validate(note)?;
    let bytes = serde_json::to_vec(note).map_err(CodecError::Json)?;
    if bytes.len() > PERSONAL_NOTE_MAX_BYTES {
        return Err(CodecError::TooLarge);
    }
    Ok(bytes)
}

/// Panics for invalid or oversized records. Use try_encode for unchecked edits.
pub fn encode(note: &PersonalNote) -> Vec<u8> {
    try_encode(note).expect("expected a valid personal note within the size limit")
}

pub fn decode(bytes: &[u8]) -> Result<PersonalNote, CodecError> {
    if bytes.len() > PERSONAL_NOTE_MAX_BYTES {
        return Err(CodecError::TooLarge);
    }
    let json = std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)?;
    let note = serde_json::from_str(json).map_err(CodecError::Json)?;
    validate(&note)?;
    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "personal:12345678-abcd-4567-89ab-123456789abc";

    fn note() -> PersonalNote {
        PersonalNote {
            version: 1,
            id: ID.parse().unwrap(),
            title: "東京 📝".into(),
            created_at_ms: 1,
            updated_at_ms: 2,
            revision: 3,
            blocks: vec![
                Block {
                    id: "a".into(),
                    kind: BlockKind::Text {
                        text: "café\nनमस्ते".into(),
                    },
                },
                Block {
                    id: "b".into(),
                    kind: BlockKind::Checklist {
                        text: "買う".into(),
                        checked: true,
                    },
                },
                Block {
                    id: "c".into(),
                    kind: BlockKind::Reference {
                        target: "meeting:opaque:1".into(),
                        caption: Some("会議".into()),
                    },
                },
            ],
        }
    }

    #[test]
    fn unicode_and_all_blocks_round_trip_stably() {
        let original = note();
        assert_eq!(original.id.to_string(), ID);
        let bytes = encode(&original);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded, original);
        assert_eq!(encode(&decoded), bytes);
    }

    #[test]
    fn only_canonical_v4_ids() {
        let mut record = serde_json::to_value(note()).unwrap();
        for bad in [
            String::new(),
            "personal:".into(),
            ID.replace("personal:", "meeting:"),
            ID.replace("-4567", "-1567"),
            ID.replace("-89ab", "-c9ab"),
            ID.replace("abcd", "ABCD"),
            ID.replace(':', ":{") + "}",
            ID.replace('-', ""),
            ID.replace("ab", ".."),
            ID.replace('a', "/"),
            ID.replace('b', "\\"),
            ID.to_owned() + "x",
        ] {
            assert!(bad.parse::<PersonalNoteId>().is_err(), "{bad}");
            record["id"] = bad.into();
            assert!(decode(&serde_json::to_vec(&record).unwrap()).is_err());
        }
    }

    #[test]
    fn checks_only_catalogue_prefix_and_nonempty_payload() {
        let mut n = note();
        for prefix in [
            "meeting",
            "capture",
            "capture-path",
            "notebook",
            "other",
            "",
        ] {
            n.blocks[2].kind = BlockKind::Reference {
                target: format!("{prefix}:opaque:2"),
                caption: None,
            };
            let result = decode(&serde_json::to_vec(&n).unwrap());
            assert_eq!(result.is_ok(), !matches!(prefix, "other" | ""));
        }
        n.blocks[2].kind = BlockKind::Reference {
            target: "meeting:".into(),
            caption: None,
        };
        assert!(matches!(
            decode(&serde_json::to_vec(&n).unwrap()),
            Err(CodecError::InvalidReference)
        ));
    }

    #[test]
    fn rejects_duplicate_or_blank_block_ids_and_unknown_versions() {
        let mut n = note();
        n.blocks[1].id = "a".into();
        assert!(matches!(
            decode(&serde_json::to_vec(&n).unwrap()),
            Err(CodecError::DuplicateBlockId)
        ));
        n.blocks[1].id.clear();
        assert!(matches!(
            decode(&serde_json::to_vec(&n).unwrap()),
            Err(CodecError::InvalidId)
        ));
        for version in [0, 2] {
            let mut n = note();
            n.version = version;
            assert!(matches!(
                decode(&serde_json::to_vec(&n).unwrap()),
                Err(CodecError::UnsupportedVersion(_))
            ));
        }
    }

    #[test]
    fn inclusive_byte_limit() {
        let mut n = note();
        n.title.clear();
        n.title = "x".repeat(PERSONAL_NOTE_MAX_BYTES - encode(&n).len());
        let mut bytes = encode(&n);
        assert_eq!(decode(&bytes).unwrap(), n);
        bytes.push(b' ');
        assert!(matches!(decode(&bytes), Err(CodecError::TooLarge)));
        n.title.push('x');
        assert!(matches!(try_encode(&n), Err(CodecError::TooLarge)));
    }

    #[test]
    fn refuses_invalid_utf8_and_malformed_json() {
        assert!(matches!(decode(&[0xff]), Err(CodecError::InvalidUtf8)));
        assert!(matches!(decode(b"{"), Err(CodecError::Json(_))));
    }
}
