//! Resilient RFC-4180 Granola CSV parser and idempotent SideNote meeting importer.

use super::super::{
    Meeting, Point, Summary, Todo, Topic, file_reads, live, meeting_delete,
    memory::{MemoryProposal, MemorySource, MemoryStore, ProposalOp, RecordType, proposal_id},
    store_io,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

/// Maximum CSV payload accepted by the importer (32 MiB).
pub const MAX_CSV_BYTES: usize = 32 * 1024 * 1024;
/// Maximum columns retained per CSV record during tokenization.
pub const MAX_CSV_COLUMNS: usize = 128;
/// Maximum CSV rows retained during tokenization (header plus data rows).
pub const MAX_CSV_ROWS: usize = 10_000;
/// Maximum `notes.md` size accepted by SideNote's native reader (1 MiB).
pub const MAX_NOTES_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_ATTENDEES: usize = 200;
const MAX_ATTENDEE_CHARS: usize = 120;
const MAX_LIST_JSON_BYTES: usize = 64 * 1024;
const MAX_PROPOSAL_PEOPLE: usize = 50;
const HIGH_BIT: u64 = 1u64 << 63;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GranolaRow {
    pub row_number: usize,
    pub source_id: Option<String>,
    pub title: String,
    pub started_ms: Option<i64>,
    pub summary_md: String,
    pub notes_md: String,
    pub transcript: String,
    pub attendees: Vec<String>,
    pub tags: Vec<String>,
    pub dedup_hash: String,
    pub meeting_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowWarning {
    pub row_number: usize,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCsv {
    pub total_rows: usize,
    pub rows: Vec<GranolaRow>,
    pub skipped_count: usize,
    pub warnings: Vec<RowWarning>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowAction {
    New,
    DuplicateExisting,
    DuplicateInBatch,
    Suppressed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRow {
    pub row: GranolaRow,
    pub action: RowAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    pub total_rows: usize,
    pub new_count: usize,
    pub duplicate_count: usize,
    pub skipped_count: usize,
    pub rows: Vec<PreviewRow>,
    pub warnings: Vec<RowWarning>,
}

#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    pub index_memory: bool,
    pub state_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub preview: ImportPreview,
    pub imported_ids: Vec<String>,
    pub memory_proposals_staged: usize,
}

/// Parses a Granola CSV export into normalized meeting rows and non-fatal warnings.
pub fn parse_granola_csv(input: &str) -> io::Result<ParsedCsv> {
    if input.len() > MAX_CSV_BYTES {
        return Err(store_io::invalid("CSV input exceeds 32 MiB limit"));
    }
    let records = parse_rfc4180(input.strip_prefix('\u{feff}').unwrap_or(input))?;
    let Some((header, data)) = records.split_first() else {
        return Err(store_io::invalid("CSV input is empty"));
    };
    let cols = map_columns(header)?;
    let (mut rows, mut warnings, mut skipped_count) = (Vec::new(), Vec::new(), 0);
    for (idx, rec) in data.iter().enumerate() {
        let n = idx + 2;
        let get = |k: usize| cols[k].and_then(|i| rec.get(i)).map_or("", String::as_str);
        let source_id: Option<String> =
            (!get(0).trim().is_empty()).then(|| get(0).trim().to_owned());
        let (raw_title, raw_date) = (get(1).trim(), get(2).trim());
        let (summary_md, notes_md, transcript) = (clean(get(3)), clean(get(4)), clean(get(5)));
        if [raw_title, &summary_md, &notes_md, &transcript]
            .iter()
            .all(|s| s.is_empty())
        {
            skipped_count += 1;
            warn(&mut warnings, n, "Skipped empty row");
            continue;
        }
        let title: String = if raw_title.is_empty() {
            warn(&mut warnings, n, "Missing title; used Untitled meeting");
            "Untitled meeting".to_owned()
        } else {
            raw_title.to_owned()
        };
        let started_ms = (!raw_date.is_empty()).then(|| parse_ts(raw_date)).flatten();
        if !raw_date.is_empty() && started_ms.is_none() {
            warn(&mut warnings, n, format!("Unparsed date '{raw_date}'"));
        }
        let attendees = parse_attendees(get(6));
        let tags = sidenote_recorder::tags::normalize(
            std::iter::once("granola".to_owned()).chain(split_list(get(7), &[',', ';'], 64)),
        );
        let dk: String = started_ms.map_or_else(|| raw_date.to_owned(), |m| m.to_string());
        let att_key = attendees.join("\x1f");
        let tag_key = tags.join("\x1f");
        let parts = [
            title.as_str(),
            &dk,
            &summary_md,
            &notes_md,
            &transcript,
            &att_key,
            &tag_key,
        ];
        let (dedup_hash, suffix) = dedup(source_id.as_deref(), &parts);
        let prefix = started_ms.filter(|&ms| ms > 0).unwrap_or(0);
        let row = GranolaRow {
            row_number: n,
            source_id,
            title,
            started_ms,
            summary_md,
            notes_md,
            transcript,
            attendees,
            tags,
            dedup_hash,
            meeting_id: format!("{prefix}-{suffix}"),
        };
        if let Err(err) = build_payload(&row) {
            skipped_count += 1;
            warn(&mut warnings, n, format!("Skipped row: {err}"));
            continue;
        }
        rows.push(row);
    }
    Ok(ParsedCsv {
        total_rows: data.len(),
        rows,
        skipped_count,
        warnings,
    })
}

struct DirInventory {
    entry_count: usize,
    dir_names: HashSet<String>,
    saved_ids: HashSet<String>,
    saved_by_suffix: HashMap<String, String>,
    suppressed_ids: HashSet<String>,
    suppressed_suffixes: HashSet<String>,
}

fn inspect_meetings_root(
    meetings_root: &Path,
    state_dir: Option<&Path>,
) -> io::Result<DirInventory> {
    let entries = file_reads::entries(meetings_root)?;
    let entry_count = entries.len();
    let (mut dir_names, mut saved_ids, mut saved_by_suffix) =
        (HashSet::new(), HashSet::new(), HashMap::new());
    for entry in entries {
        let f = entry.path();
        if !file_reads::directory(&f) {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        dir_names.insert(id.clone());
        if f.join("english-summary.json").try_exists()? {
            if let Some((_, s)) = id.rsplit_once('-') {
                saved_by_suffix.entry(s.to_owned()).or_insert(id.clone());
            }
            saved_ids.insert(id);
        }
    }
    let effective_state = state_dir
        .map(Path::to_path_buf)
        .or_else(|| (meetings_root == super::super::meetings_dir()).then(super::super::state_dir));
    let (mut suppressed_ids, mut suppressed_suffixes) = (HashSet::new(), HashSet::new());
    if let Some(state) = effective_state {
        for id in meeting_delete::suppressed_ids(&state)? {
            if let Some((_, s)) = id.rsplit_once('-') {
                suppressed_suffixes.insert(s.to_owned());
            }
            suppressed_ids.insert(id);
        }
    }
    Ok(DirInventory {
        entry_count,
        dir_names,
        saved_ids,
        saved_by_suffix,
        suppressed_ids,
        suppressed_suffixes,
    })
}

fn ensure_capacity(existing_entries: usize, added_entries: usize) -> io::Result<()> {
    if existing_entries.saturating_add(added_entries) > file_reads::ENTRIES_MAX {
        return Err(store_io::invalid(
            "Import would exceed the 8,192 meeting folder limit",
        ));
    }
    Ok(())
}

fn preview_with_inventory(parsed: ParsedCsv, inv: &DirInventory) -> ImportPreview {
    let (mut seen, mut rows, mut new_count, mut duplicate_count) =
        (HashSet::new(), Vec::new(), 0, 0);
    let mut skipped_count = parsed.skipped_count;
    let mut warnings = parsed.warnings;
    for mut row in parsed.rows {
        let sfx = row
            .meeting_id
            .rsplit_once('-')
            .map_or("", |(_, s)| s)
            .to_owned();
        let action = if inv.suppressed_ids.contains(&row.meeting_id)
            || inv.suppressed_suffixes.contains(&sfx)
        {
            skipped_count += 1;
            warn(&mut warnings, row.row_number, "Skipped deleted meeting");
            RowAction::Suppressed
        } else if inv.saved_ids.contains(&row.meeting_id) {
            duplicate_count += 1;
            RowAction::DuplicateExisting
        } else if let Some(saved_id) = inv.saved_by_suffix.get(&sfx) {
            row.meeting_id = saved_id.clone();
            duplicate_count += 1;
            RowAction::DuplicateExisting
        } else if !seen.insert(sfx) {
            duplicate_count += 1;
            RowAction::DuplicateInBatch
        } else {
            new_count += 1;
            RowAction::New
        };
        rows.push(PreviewRow { row, action });
    }
    ImportPreview {
        total_rows: parsed.total_rows,
        new_count,
        duplicate_count,
        skipped_count,
        rows,
        warnings,
    }
}

fn sibling_path(meetings_root: &Path, suffix: &str) -> io::Result<PathBuf> {
    let abs = std::path::absolute(meetings_root)?;
    let name = abs.file_name().map_or_else(
        || "meetings".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let file = format!(".{name}.{suffix}");
    Ok(abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| abs.join(&file), |p| p.join(&file)))
}

/// Computes a dry-run preview against `meetings_root` without writing to disk.
pub fn preview_granola_csv(input: &str, meetings_root: &Path) -> io::Result<ImportPreview> {
    preview_granola_csv_in(input, meetings_root, None)
}

/// Computes a dry-run preview against `meetings_root` and optional `state_dir` without writing.
pub fn preview_granola_csv_in(
    input: &str,
    meetings_root: &Path,
    state_dir: Option<&Path>,
) -> io::Result<ImportPreview> {
    let parsed = parse_granola_csv(input)?;
    let inv = inspect_meetings_root(meetings_root, state_dir)?;
    Ok(preview_with_inventory(parsed, &inv))
}

/// Imports new Granola CSV rows into `meetings_root` idempotently.
pub fn import_granola_csv(
    input: &str,
    meetings_root: &Path,
    options: &ImportOptions,
) -> io::Result<ImportReport> {
    let parsed = parse_granola_csv(input)?;
    let _lock = store_io::lock(&sibling_path(meetings_root, "granola-import.lock")?)?;
    let inv = inspect_meetings_root(meetings_root, options.state_dir.as_deref())?;
    let preview = preview_with_inventory(parsed, &inv);
    let added_entries = preview
        .rows
        .iter()
        .filter(|e| e.action == RowAction::New && !inv.dir_names.contains(&e.row.meeting_id))
        .count();
    ensure_capacity(inv.entry_count, added_entries)?;
    let staging_root = sibling_path(meetings_root, "granola-import-staging")?;
    let mut staged_dir_created = false;
    let (mut imported_ids, mut candidates) = (Vec::new(), Vec::new());
    for entry in &preview.rows {
        if entry.action == RowAction::New {
            if !staged_dir_created {
                fs::create_dir_all(meetings_root)?;
                fs::create_dir_all(&staging_root)?;
                staged_dir_created = true;
            }
            write_meeting(meetings_root, &staging_root, &entry.row)?;
            imported_ids.push(entry.row.meeting_id.clone());
        }
        if options.index_memory
            && matches!(entry.action, RowAction::New | RowAction::DuplicateExisting)
            && let Ok(meeting) = Meeting::load(&meetings_root.join(&entry.row.meeting_id))
            && let Some(p) = memory_proposal(&meeting)
        {
            candidates.push(p);
        }
    }
    if staged_dir_created {
        let _ = fs::remove_dir(&staging_root);
    }
    let memory_proposals_staged = if options.index_memory && !candidates.is_empty() {
        let store = options
            .state_dir
            .clone()
            .map(MemoryStore::new)
            .unwrap_or_default();
        let mut existing: HashSet<String> = store
            .load()?
            .proposals
            .into_iter()
            .map(|p| p.proposal.id)
            .collect();
        let pending: Vec<_> = candidates
            .into_iter()
            .filter(|p| existing.insert(p.id.clone()))
            .collect();
        if pending.is_empty() {
            0
        } else {
            for chunk in pending.chunks(64) {
                store.stage_proposals(chunk)?;
            }
            let committed: HashSet<String> = store
                .load()?
                .proposals
                .into_iter()
                .map(|p| p.proposal.id)
                .collect();
            pending.iter().filter(|p| committed.contains(&p.id)).count()
        }
    } else {
        0
    };
    Ok(ImportReport {
        preview,
        imported_ids,
        memory_proposals_staged,
    })
}

fn warn(out: &mut Vec<RowWarning>, row_number: usize, reason: impl Into<String>) {
    out.push(RowWarning {
        row_number,
        reason: reason.into(),
    });
}

fn clean(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").trim().into()
}

fn parse_rfc4180(input: &str) -> io::Result<Vec<Vec<String>>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut in_q, mut after_q, mut start, mut line) = (false, false, true, 1usize);
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match (in_q, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => (in_q, after_q) = (false, true),
            (true, ch) => field.push(ch),
            (false, '"') if start => (in_q, start) = (true, false),
            (false, ',') => {
                if row.len() + 1 >= MAX_CSV_COLUMNS {
                    return Err(store_io::invalid(&format!(
                        "CSV row {line} exceeds {MAX_CSV_COLUMNS} column limit"
                    )));
                }
                row.push(std::mem::take(&mut field));
                (start, after_q) = (true, false);
            }
            (false, '\r' | '\n') => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if rows.len() >= MAX_CSV_ROWS {
                    return Err(store_io::invalid(&format!(
                        "CSV exceeds {MAX_CSV_ROWS} row limit"
                    )));
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                (line, start, after_q) = (line + 1, true, false);
            }
            (false, ch) if after_q && !ch.is_whitespace() => {
                return Err(store_io::invalid(&format!("Malformed CSV at row {line}")));
            }
            (false, _) if after_q => {}
            (false, ch) => {
                field.push(ch);
                start = false;
            }
        }
    }
    if in_q {
        return Err(store_io::invalid(&format!("Unclosed quote at row {line}")));
    }
    if !field.is_empty() || !row.is_empty() {
        if rows.len() >= MAX_CSV_ROWS {
            return Err(store_io::invalid(&format!(
                "CSV exceeds {MAX_CSV_ROWS} row limit"
            )));
        }
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

fn map_columns(header: &[String]) -> io::Result<[Option<usize>; 8]> {
    if header.iter().all(|c| c.trim().is_empty()) {
        return Err(store_io::invalid("CSV input is empty"));
    }
    const ALIASES: [&[&str]; 8] = [
        &["id", "granola_id", "meeting_id", "document_id", "note_id"],
        &[
            "title",
            "document_title",
            "meeting_title",
            "name",
            "subject",
        ],
        &[
            "date",
            "document_created",
            "created_at",
            "created",
            "started_at",
            "timestamp",
        ],
        &["summary", "ai_notes", "enhanced_notes", "granola_notes"],
        &["notes", "my_notes", "user_notes", "private_notes"],
        &["transcript", "full_transcript", "raw_transcript"],
        &["attendees", "participants", "people", "guests", "invitees"],
        &["tags", "folder", "folders", "labels"],
    ];
    let norm: Vec<String> = header
        .iter()
        .map(|h| {
            h.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join("_")
        })
        .collect();
    let cols = ALIASES.map(|a| a.iter().find_map(|n| norm.iter().position(|h| h == n)));
    if [cols[1], cols[3], cols[4], cols[5]]
        .iter()
        .all(Option::is_none)
    {
        return Err(store_io::invalid("CSV header has no Granola columns"));
    }
    Ok(cols)
}

fn parse_ts(raw: &str) -> Option<i64> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis());
    }
    if raw.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = raw.parse::<i64>()
    {
        return match raw.len() {
            13.. => Some(n),
            9..=12 => n.checked_mul(1_000),
            _ => None,
        };
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f%#z", "%Y-%m-%d %H:%M%#z"] {
        if let Ok(dt) = DateTime::parse_from_str(raw, f) {
            return Some(dt.timestamp_millis());
        }
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, f) {
            return Some(dt.and_utc().timestamp_millis());
        }
    }
    for f in ["%Y-%m-%d", "%m/%d/%Y", "%b %d, %Y", "%d %b %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(raw, f) {
            return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
        }
    }
    None
}

fn split_list(raw: &str, seps: &[char], limit: usize) -> Vec<String> {
    let t = raw.trim();
    if t.is_empty() {
        return Vec::new();
    }
    if t.starts_with('[')
        && t.len() <= MAX_LIST_JSON_BYTES
        && let Ok(v) = serde_json::from_str::<Vec<String>>(t)
    {
        return v
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .take(limit)
            .collect();
    }
    t.split(seps)
        .filter(|s| !s.trim().is_empty())
        .take(limit)
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_attendees(raw: &str) -> Vec<String> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for item in split_list(raw, &[',', ';', '\n'], MAX_ATTENDEES) {
        let t = item.trim().trim_matches(['"', '\'']);
        let name: String = t
            .split_once('<')
            .map(|(n, _)| n.trim().trim_matches(['"', '\'']))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| t.trim_matches(['<', '>']).trim())
            .chars()
            .take(MAX_ATTENDEE_CHARS)
            .collect();
        let name = name.trim();
        if !name.is_empty() && seen.insert(name.to_ascii_lowercase()) {
            out.push(name.to_owned());
        }
    }
    out
}

fn dedup(source_id: Option<&str>, parts: &[&str]) -> (String, u64) {
    let mut h = blake3::Hasher::new();
    if let Some(id) = source_id {
        h.update(b"granola-csv:v1:id\0");
        h.update(id.as_bytes());
    } else {
        h.update(b"granola-csv:v1:content\0");
        for p in parts {
            h.update(p.as_bytes());
            h.update(b"\0");
        }
    }
    let d = h.finalize();
    let suffix = u64::from_le_bytes(d.as_bytes()[..8].try_into().unwrap()) | HIGH_BIT;
    (d.to_hex().to_string(), suffix)
}

struct MeetingPayload<'a> {
    manifest_bytes: Vec<u8>,
    summary_bytes: Vec<u8>,
    notes: Option<&'a str>,
    transcript: &'a str,
}

fn build_payload(row: &GranolaRow) -> io::Result<MeetingPayload<'_>> {
    let manifest_bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "status": "complete", "title": row.title, "title_source": "user", "created_at_ms": row.started_ms,
        "tags": row.tags, "import": { "source": "granola_csv", "source_id": row.source_id, "dedup_hash": row.dedup_hash },
    }))?;
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(store_io::invalid("Imported manifest exceeds 1 MiB limit"));
    }
    if row.transcript.len() as u64 > live::ROLLING_MAX_BYTES {
        return Err(store_io::invalid(
            "Imported transcript exceeds 24 MiB limit",
        ));
    }
    let notes = [&row.notes_md, &row.summary_md]
        .into_iter()
        .find(|s| !s.is_empty())
        .map(String::as_str);
    if notes.is_some_and(|b| b.len() > MAX_NOTES_BYTES) {
        return Err(store_io::invalid("Imported notes exceed 1 MiB limit"));
    }
    let src = [&row.summary_md, &row.notes_md]
        .into_iter()
        .find(|s| !s.is_empty())
        .map_or("", String::as_str);
    let (mut context, mut topics, mut todo) = (Vec::new(), Vec::<Topic>::new(), Vec::new());
    for line in src.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(h) = line.strip_prefix('#') {
            let h = h.trim_start_matches('#').trim();
            if !h.is_empty() {
                topics.push(Topic {
                    title: h.into(),
                    points: Vec::new(),
                });
            }
            continue;
        }
        let text = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line)
            .trim();
        let done = text
            .strip_prefix("[x] ")
            .or_else(|| text.strip_prefix("[X] "));
        if let Some(t) = text.strip_prefix("[ ] ").or(done) {
            if !t.trim().is_empty() {
                let status = if done.is_some() {
                    "done".to_owned()
                } else {
                    String::new()
                };
                let id = format!("granola-task-{}", todo.len() + 1);
                todo.push(Todo {
                    id,
                    task: t.trim().into(),
                    status,
                    ..Default::default()
                });
            }
        } else if let Some(topic) = topics.last_mut() {
            topic.points.push(Point {
                kind: "note".into(),
                text: text.into(),
                ..Default::default()
            });
        } else {
            context.push(text.into());
        }
    }
    let summary_bytes = serde_json::to_vec_pretty(&Summary {
        schema: 1,
        title: row.title.clone(),
        kind: "Granola import".into(),
        people: row.attendees.clone(),
        context,
        topics,
        todo,
        ..Default::default()
    })?;
    if summary_bytes.len() as u64 > file_reads::SUMMARY_MAX {
        return Err(store_io::invalid("Imported summary exceeds 16 MiB limit"));
    }
    Ok(MeetingPayload {
        manifest_bytes,
        summary_bytes,
        notes,
        transcript: &row.transcript,
    })
}

fn write_meeting(meetings_root: &Path, staging_root: &Path, row: &GranolaRow) -> io::Result<()> {
    let payload = build_payload(row)?;
    let staged = tempfile::tempdir_in(staging_root)?;
    let dir = staged.path();
    store_io::atomic_write(&dir.join("manifest.json"), &payload.manifest_bytes)?;
    if !payload.transcript.is_empty() {
        store_io::atomic_write(
            &dir.join("english-transcript.md"),
            payload.transcript.as_bytes(),
        )?;
    }
    if let Some(body) = payload.notes {
        store_io::atomic_write(&dir.join(live::NOTES_FILE), body.as_bytes())?;
    }
    store_io::atomic_write(&dir.join("english-summary.json"), &payload.summary_bytes)?;
    let final_folder = meetings_root.join(&row.meeting_id);
    if final_folder.try_exists()? {
        fs::remove_dir_all(&final_folder)?;
    }
    store_io::retry_sharing_violation(|| fs::rename(dir, &final_folder))?;
    let _ = staged.keep();
    Ok(())
}

fn memory_proposal(meeting: &Meeting) -> Option<MemoryProposal> {
    let snippet: String = meeting
        .summary
        .context
        .iter()
        .map(String::as_str)
        .chain(
            meeting
                .summary
                .topics
                .iter()
                .flat_map(|t| t.points.iter().map(|p| p.text.as_str())),
        )
        .chain(meeting.summary.topics.iter().map(|t| t.title.as_str()))
        .chain(meeting.notes.lines())
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', ' ']).trim())
        .find(|l| !l.is_empty())?
        .chars()
        .take(240)
        .collect();
    let title: String = meeting.title.chars().take(120).collect();
    let people: Vec<String> = meeting
        .summary
        .people
        .iter()
        .take(MAX_PROPOSAL_PEOPLE)
        .map(|p| p.chars().take(MAX_ATTENDEE_CHARS).collect())
        .collect();
    let mut proposal = MemoryProposal {
        id: String::new(),
        op: ProposalOp::Add,
        target_id: None,
        text: format!("{title}: {snippet}"),
        record_type: RecordType::Story,
        project: None,
        people,
        sources: vec![MemorySource::Meeting {
            reference: format!("[[{}]]", meeting.id),
        }],
        rationale: "Imported from Granola CSV".into(),
        target_updated_at: None,
    };
    proposal.id = proposal_id(&proposal);
    Some(proposal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{StateStore, export::export_markdown, scan_catalog, todo_done};

    const CSV: &str = "\u{feff}id,Title,Created At,Enhanced Notes,My Notes,Transcript,Attendees,Tags\r\n\
grn_001,\"Q4 Launch, \"\"Alpha\"\" Review\",2026-10-15T14:30:00Z,\"## Key Decisions\n- Ship beta to 50 users\n- [ ] Finalize pricing copy\n- [x] Confirm launch slot\",\"Ask Maya about \"\"beta\"\" metrics\nLine 2\",\"Speaker 1: Welcome everyone.\nSpeaker 2: Ready to launch.\",\"Maya Chen <maya@northwind.io>, Priya Rao; maya chen\",\"launch, Q4\"\r\n\
grn_002,Design Sync,2026-10-16 09:00,\"## UI Polish\n- Tighten sidebar spacing\",\"\",\"\",\"Alex Rivera\",\"design\"\r\n";

    #[test]
    fn parses_multiline_markdown_escaped_quotes_and_optional_columns() {
        let p = parse_granola_csv(CSV).unwrap();
        assert_eq!((p.total_rows, p.skipped_count, p.warnings.len()), (2, 0, 0));
        let f = &p.rows[0];
        assert_eq!(
            (f.source_id.as_deref(), f.title.as_str(), f.started_ms),
            (
                Some("grn_001"),
                "Q4 Launch, \"Alpha\" Review",
                Some(1_792_074_600_000)
            )
        );
        assert!(
            f.notes_md
                .contains("Ask Maya about \"beta\" metrics\nLine 2")
        );
        assert_eq!(f.attendees, ["Maya Chen", "Priya Rao"]);
        assert_eq!(f.tags, ["granola", "launch", "Q4"]);
        let doc_csv = "document_id,document_created,document_title,summary,notes,transcript\n\
doc_99,2026-10-15T14:30:00Z,Granola Doc Export,Summary body,User note,Transcript line\n";
        let doc = parse_granola_csv(doc_csv).unwrap();
        assert_eq!(doc.rows.len(), 1);
        assert_eq!(doc.rows[0].source_id.as_deref(), Some("doc_99"));
        assert_eq!(doc.rows[0].title, "Granola Doc Export");
        assert_eq!(doc.rows[0].started_ms, Some(1_792_074_600_000));
        assert!(doc.warnings.is_empty());

        let min = parse_granola_csv(
            "title,notes,date\nMinimal,Body,bad-date\n,,\n,No title,2026-10-18\n",
        )
        .unwrap();
        assert_eq!(
            (
                min.total_rows,
                min.rows.len(),
                min.skipped_count,
                min.warnings.len()
            ),
            (3, 2, 1, 3)
        );
        assert_eq!(
            (
                min.rows[0].title.as_str(),
                min.rows[0].started_ms,
                min.rows[1].title.as_str()
            ),
            ("Minimal", None, "Untitled meeting")
        );
        assert!(min.rows[1].started_ms.is_some());
    }

    #[test]
    fn dry_run_preview_and_content_hash_dedup_and_malformed_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let meetings = dir.path().join("meetings");
        let batch = "id,title,date,notes\nd1,Standup,2026-10-15T09:00:00Z,A\nd1,Standup,2026-10-15T09:00:00Z,A\nd2,Retro,2026-10-16T09:00:00Z,B\n";
        let pr = preview_granola_csv(batch, &meetings).unwrap();
        assert_eq!((pr.total_rows, pr.new_count, pr.duplicate_count), (3, 2, 1));
        assert_eq!(
            pr.rows.iter().map(|r| r.action).collect::<Vec<_>>(),
            vec![RowAction::New, RowAction::DuplicateInBatch, RowAction::New]
        );
        assert!(!meetings.exists());
        let no_id = "title,date,notes\nWeekly Sync,2026-10-20,Discussed roadmap\n";
        assert_eq!(
            import_granola_csv(no_id, &meetings, &ImportOptions::default())
                .unwrap()
                .imported_ids
                .len(),
            1
        );
        let pr2 = preview_granola_csv(no_id, &meetings).unwrap();
        assert_eq!(
            (pr2.new_count, pr2.duplicate_count, pr2.rows[0].action),
            (0, 1, RowAction::DuplicateExisting)
        );
        for bad in [
            "",
            "foo,bar\n1,2\n",
            "title,notes\n\"Unclosed,text",
            "title,notes\n\"Bad\"extra,text",
        ] {
            assert!(parse_granola_csv(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn import_writes_native_store_indexes_memory_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let (meetings, state, peers) = (
            dir.path().join("meetings"),
            dir.path().join("state"),
            dir.path().join("peers"),
        );
        let opts = ImportOptions {
            index_memory: true,
            state_dir: Some(state.clone()),
        };
        let r1 = import_granola_csv(CSV, &meetings, &opts).unwrap();
        assert_eq!((r1.imported_ids.len(), r1.memory_proposals_staged), (2, 2));
        let (loaded, errors) = scan_catalog(&state, &meetings, &peers);
        assert!(errors.is_empty() && loaded.len() == 2, "{errors:?}");
        let alpha = loaded
            .iter()
            .find(|m| m.title == "Q4 Launch, \"Alpha\" Review")
            .unwrap();
        assert_eq!(alpha.summary.people, ["Maya Chen", "Priya Rao"]);
        assert_eq!(alpha.summary.topics[0].title, "Key Decisions");
        assert_eq!(alpha.summary.todo[0].task, "Finalize pricing copy");
        let completed = &alpha.summary.todo[1];
        assert!(!completed.id.is_empty() && todo_done(completed, None));
        let reopened = StateStore::new(state.clone())
            .set_task_tick_view(&alpha.id, completed.text(), &completed.id, false)
            .unwrap();
        assert!(!todo_done(completed, Some(&reopened.value.checked)));
        assert!(alpha.notes.contains("Ask Maya about \"beta\" metrics") && alpha.lines.len() == 2);
        assert!(export_markdown(alpha).contains("tags:\n  - \"granola\""));
        assert_eq!(
            Meeting::load(&meetings.join(&r1.imported_ids[0]))
                .unwrap()
                .title,
            alpha.title
        );
        assert_eq!(
            MemoryStore::new(state.clone())
                .list_pending_proposals()
                .unwrap()
                .len(),
            2
        );
        let r2 = import_granola_csv(CSV, &meetings, &opts).unwrap();
        assert_eq!(
            (
                r2.preview.new_count,
                r2.preview.duplicate_count,
                r2.imported_ids.len(),
                r2.memory_proposals_staged
            ),
            (0, 2, 0, 0)
        );
        assert_eq!(scan_catalog(&state, &meetings, &peers).0.len(), 2);
    }

    #[test]
    fn resumes_incomplete_import_retries_memory_and_skips_oversized_notes() {
        let dir = tempfile::tempdir().unwrap();
        let (meetings, state) = (dir.path().join("meetings"), dir.path().join("state"));
        let csv = "id,title,date,notes\ninc1,Partial,2026-10-15T09:00:00Z,Body text\n";
        let id = parse_granola_csv(csv).unwrap().rows[0].meeting_id.clone();
        let partial = meetings.join(&id);
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join(live::NOTES_FILE), "stale").unwrap();
        std::fs::write(partial.join("english-transcript.md"), "stale transcript").unwrap();

        let pr = preview_granola_csv(csv, &meetings).unwrap();
        assert_eq!((pr.new_count, pr.rows[0].action), (1, RowAction::New));

        let no_mem = import_granola_csv(csv, &meetings, &ImportOptions::default()).unwrap();
        assert_eq!(
            (no_mem.imported_ids.len(), no_mem.memory_proposals_staged),
            (1, 0)
        );
        assert!(!partial.join("english-transcript.md").exists());
        let with_mem = ImportOptions {
            index_memory: true,
            state_dir: Some(state.clone()),
        };
        let retry = import_granola_csv(csv, &meetings, &with_mem).unwrap();
        assert_eq!(
            (retry.imported_ids.len(), retry.memory_proposals_staged),
            (0, 1)
        );
        let again = import_granola_csv(csv, &meetings, &with_mem).unwrap();
        assert_eq!(again.memory_proposals_staged, 0);

        let huge = format!("title,notes\nToo Big,{}\n", "x".repeat(MAX_NOTES_BYTES + 1));
        let oversized = preview_granola_csv(&huge, &meetings).unwrap();
        assert_eq!((oversized.new_count, oversized.skipped_count), (0, 1));
        assert!(oversized.warnings[0].reason.contains("1 MiB"));

        let huge_title = format!("title,notes\n{},ok\n", "t".repeat(MAX_MANIFEST_BYTES + 1));
        let oversized_manifest = preview_granola_csv(&huge_title, &meetings).unwrap();
        assert_eq!(
            (
                oversized_manifest.new_count,
                oversized_manifest.skipped_count
            ),
            (0, 1)
        );

        let redated =
            "id,title,date,notes\ninc1,Partial,2026-10-18T12:00:00Z,Revised conflicting body\n";
        let redated_report = import_granola_csv(redated, &meetings, &with_mem).unwrap();
        assert_eq!(redated_report.preview.rows[0].row.meeting_id, id);
        assert_eq!(redated_report.memory_proposals_staged, 0);
        assert_eq!(
            MemoryStore::new(state.clone())
                .list_pending_proposals()
                .unwrap()
                .len(),
            1
        );

        let distinct_att =
            "title,date,notes,attendees\nSync,2026-10-20,Notes,Alice\nSync,2026-10-20,Notes,Bob\n";
        let att_pr = preview_granola_csv(distinct_att, &meetings).unwrap();
        assert_eq!((att_pr.new_count, att_pr.duplicate_count), (2, 0));

        let sup_csv = "id,title,date,notes\nsup1,Deleted,2026-10-15T09:00:00Z,Body\n";
        let sup_id = parse_granola_csv(sup_csv).unwrap().rows[0]
            .meeting_id
            .clone();
        store_io::write(
            &state.join("local/deleted-meeting-ids.json"),
            &std::collections::BTreeMap::from([(sup_id.clone(), "tx1")]),
        )
        .unwrap();
        let sup_rep = import_granola_csv(sup_csv, &meetings, &with_mem).unwrap();
        assert_eq!(
            (
                sup_rep.preview.rows[0].action,
                sup_rep.imported_ids.len(),
                sup_rep.preview.skipped_count
            ),
            (RowAction::Suppressed, 0, 1)
        );
        assert!(!meetings.join(&sup_id).exists());

        let wide = format!("title{}\n", ",".repeat(MAX_CSV_COLUMNS));
        assert!(parse_granola_csv(&wide).is_err());

        assert_eq!(
            sibling_path(Path::new("meetings"), "lock").unwrap(),
            sibling_path(Path::new("./meetings"), "lock").unwrap()
        );
        assert!(parse_attendees(&";".repeat(10_000)).is_empty());
        assert_eq!(
            parse_attendees(&"a".repeat(MAX_ATTENDEE_CHARS + 50))[0].len(),
            MAX_ATTENDEE_CHARS
        );
        let heading_only = "title,summary,notes\nLaunch,\"## Customer approved\n## Next steps\n- [ ] Email\",Private\n";
        let h_rep = import_granola_csv(heading_only, &meetings, &ImportOptions::default()).unwrap();
        let h_loaded = Meeting::load(&meetings.join(&h_rep.imported_ids[0])).unwrap();
        assert_eq!(h_loaded.summary.topics.len(), 2);
        assert_eq!(h_loaded.summary.topics[0].title, "Customer approved");

        assert!(ensure_capacity(file_reads::ENTRIES_MAX, 0).is_ok());
        assert!(ensure_capacity(file_reads::ENTRIES_MAX, 1).is_err());
    }
}
