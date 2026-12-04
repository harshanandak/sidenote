use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(super) struct SpeakerNames(Option<BTreeMap<String, String>>);

impl SpeakerNames {
    pub fn read(folder: &Path) -> Self {
        super::file_reads::read(&folder.join("manifest.json"), 1024 * 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map_or_else(Self::default, |manifest| Self::from_manifest(&manifest))
    }

    pub fn from_manifest(manifest: &Value) -> Self {
        Self(manifest.get("speakers").map(|table| {
            table
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let id = entry["id"].as_str()?;
                    let name = entry["name"].as_str()?.trim();
                    (!name.is_empty()).then(|| (id.to_owned(), name.to_owned()))
                })
                .collect()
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

fn hex_id(speaker: &str) -> bool {
    speaker
        .strip_prefix('s')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn resolve_saved_transcript(folder: &Path, raw: String) -> String {
    if !raw.contains("] s") {
        return raw;
    }
    let names = SpeakerNames::read(folder);
    let mut rendered = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        if let Some((time, rest)) = line
            .strip_prefix('[')
            .and_then(|line| line.split_once("] "))
            && let Some((id, suffix)) = rest.split_once(" (")
            && hex_id(id)
        {
            let name = names.lookup(id).unwrap_or("Them");
            let label = name.split_whitespace().collect::<Vec<_>>().join("_");
            rendered.push_str(&format!("[{time}] {label} ({suffix}"));
        } else {
            rendered.push_str(line);
        }
    }
    rendered
}
