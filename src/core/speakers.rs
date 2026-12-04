use serde_json::Value;
use std::{collections::BTreeMap, io, num::NonZeroU32, path::Path};

pub(super) fn manifest(folder: &Path) -> io::Result<Value> {
    Ok(serde_json::from_slice(&super::file_reads::read(
        &folder.join("manifest.json"),
        1024 * 1024,
    )?)?)
}

#[derive(Default)]
pub(super) struct SpeakerNames(Option<BTreeMap<String, String>>);

impl SpeakerNames {
    pub fn read_final(folder: &Path) -> Self {
        Self::from_manifest(&manifest(folder).unwrap_or_default(), false)
    }

    pub fn from_manifest(manifest: &Value, rolling: bool) -> Self {
        Self::from_rows(
            manifest["speakers"].as_array().map(Vec::as_slice),
            manifest["status"] == if rolling { "recording" } else { "complete" },
        )
    }

    pub fn from_rows(rows: Option<&[Value]>, matching_phase: bool) -> Self {
        Self(rows.map(|rows| {
            let mut names = BTreeMap::new();
            for row in rows.iter().filter(|_| matching_phase) {
                if let (Some(id), Some(name), Some("call_app" | "calendar" | "user")) = (
                    row["id"].as_str(),
                    row["name"].as_str(),
                    row["from"].as_str(),
                ) && hex_id(id)
                    && let Some(name) = clean_name(name)
                {
                    names.entry(id.to_owned()).or_insert(name);
                }
            }
            names
        }))
    }

    pub fn lookup(&self, id: &str) -> Option<&str> {
        self.0.as_ref()?.get(id).map(String::as_str)
    }

    pub fn resolve<'a>(&'a self, speaker: &'a str) -> Option<&'a str> {
        let speaker = speaker.trim();
        self.lookup(speaker).or_else(|| {
            // Before Hex's table, Sidenote also accepted literal names in this field.
            (self.0.is_none() && !speaker.is_empty() && !hex_id(speaker)).then_some(speaker)
        })
    }
}

pub(super) fn hex_id(speaker: &str) -> bool {
    speaker
        .strip_prefix('s')
        .and_then(|digits| digits.parse::<NonZeroU32>().ok())
        .is_some_and(|id| format!("s{id}") == speaker)
}

fn clean_name(raw: &str) -> Option<String> {
    let visible: String = raw
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some(' ')
            } else if c.is_control()
                || matches!(c, '*' | '\x60' | '[' | ']' | '<' | '>' | '\\'
            | '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
            {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    let spaced = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = spaced.chars().take(64).collect();
    let name = name.trim_end();
    (!name.is_empty()
        && !["You", "Them", "Speaker", "Notes"]
            .iter()
            .any(|label| name.eq_ignore_ascii_case(label)))
    .then(|| name.to_owned())
}

impl SpeakerNames {
    pub fn render_saved(&self, raw: String) -> String {
        if !raw.contains("] s") {
            return raw;
        }
        let mut rendered = String::with_capacity(raw.len());
        for line in raw.split_inclusive('\n') {
            if let Some((time, rest)) = line
                .strip_prefix('[')
                .and_then(|line| line.split_once("] "))
                && let Some(end) = rest.find([' ', ':'])
                && hex_id(&rest[..end])
                && (rest[end..].starts_with(" (") || rest[end..].starts_with(':'))
            {
                let name = self.lookup(&rest[..end]).unwrap_or("Them");
                let label = name.split_whitespace().collect::<Vec<_>>().join("_");
                rendered.push_str(&format!("[{time}] {label}{}", &rest[end..]));
            } else {
                rendered.push_str(line);
            }
        }
        rendered
    }
}

pub(super) fn resolve_saved_transcript(folder: &Path, raw: String) -> String {
    if !raw.contains("] s") {
        return raw;
    }
    SpeakerNames::read_final(folder).render_saved(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::meeting_router::{english_fallback, jobs};
    use serde_json::json;

    #[test]
    fn first_valid_speaker_row_wins() {
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[
                {"id":"s1","name":"Wrong origin","from":"other"},
                {"id":"s1","name":"You","from":"call_app"},
                {"id":"s1","name":"[Mira]  Fennick","from":"call_app"},
                {"id":"s1","name":"Later duplicate","from":"user"},
                {"id":"s01","name":"Invalid ID","from":"user"}
            ]}),
            false,
        );
        assert_eq!(names.lookup("s1"), Some("Mira Fennick"));
        assert_eq!(names.lookup("s01"), None);
    }

    #[test]
    fn original_lines_resolve_known_and_unknown_speaker_ids() {
        let baseline = jobs::read_baseline(
            br#"{"source":"system","start_ms":0,"end_ms":800,"text":"First","speaker":"s1"}
{"source":"system","start_ms":800,"end_ms":1000,"text":"Second","speaker":"s2"}"#,
        )
        .unwrap();
        let mut routed =
            english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        let names = SpeakerNames::from_manifest(
            &json!({"status":"complete","speakers":[
                {"id":"s1","name":"Mira Fennick","from":"call_app"}
            ]}),
            false,
        );
        assert_eq!(routed.original_lines()[0].who, "Them");
        routed.resolve_original_speakers(&names);
        let lines = routed.original_lines();
        assert_eq!(
            [lines[0].who.as_str(), lines[1].who.as_str()],
            ["Mira Fennick", "Them"]
        );
        assert_eq!(routed.baseline[0].speaker.as_deref(), Some("s1"));
    }
}
