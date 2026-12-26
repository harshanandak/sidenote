//! Speaker names the user gives a meeting's transcript. They live in their own file beside the
//! transcript and are laid over it when it is read, so the recording's files never change and
//! naming someone does not make the notes again.
use super::{
    Meeting, file_reads, meeting_delete, meeting_parts,
    meeting_router::Chunk,
    meetings,
    retranscribe::{RESTORE_FIRST, swap_pending},
    speakers, store_io,
};
use serde::{Deserialize, Serialize};
use std::ops::{Range, RangeInclusive};
use std::sync::{Arc, Mutex, Weak};
use std::{borrow::Cow, collections::BTreeMap, io, path::Path};
pub(crate) const FILE: &str = "speaker-labels.json";
const FIRST_JOIN_BACKUP: &str = "speaker-labels.join-backup.json";
const SCHEMA_SCOPED: u32 = 4;
const SCHEMA: u32 = SCHEMA_SCOPED;
type Fps = BTreeMap<String, String>;
type ScopeId = (String, SpeakerKey);
#[cfg(test)]
thread_local! {static PARSES:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
type SpLine = (u64, String);
type Pairs<'a> = (&'a [SpLine], &'a [SpLine]);
type LineEdit<'a> = (&'a RangeInclusive<u64>, Option<&'a str>, Option<&'a str>);
type OptPair<'a> = (Option<&'a str>, Option<&'a str>);
type Strs = (String, String);
type LoadedPair = (Strs, Option<Arc<JoinedRows>>);
type Dirs<'a> = (&'a Path, &'a Path);
type TargetEdit<'a> = (&'a Meeting, &'a Target, Change, Option<&'a str>);
#[derive(Deserialize)]
struct SchemaHeader {
    #[serde(default)]
    schema: u32,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum SpeakerKey {
    Cluster(String),
    Recorded(String),
}
impl SpeakerKey {
    fn token(&self) -> &str {
        match self {
            Self::Cluster(s) | Self::Recorded(s) => s,
        }
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Entry {
    Named {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        person: Option<String>,
    },
    RecordedMask,
}
fn de_buckets<'de, D: serde::Deserializer<'de>>(de: D) -> Result<BTreeMap<u64, Entry>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = BTreeMap<u64, Entry>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique second buckets")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut m: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = m.next_entry::<String, Entry>()? {
                let sec = k.parse::<u64>().map_err(serde::de::Error::custom)?;
                if out.insert(sec, v).is_some() {
                    return Err(serde::de::Error::custom("duplicate bucket"));
                }
            }
            Ok(out)
        }
    }
    de.deserialize_map(V)
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct ScopedRecord {
    part_id: String,
    speaker: SpeakerKey,
    fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<Entry>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "de_buckets"
    )]
    lines: BTreeMap<u64, Entry>,
}
/// Speaker label overrides (`names`/`lines` stay v1-safe) plus schema 2 `person_id`, fingerprints, and schema 4 `scopes`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub(crate) struct Labels {
    schema: u32,
    names: Fps,
    lines: BTreeMap<u64, Fps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meeting_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    words_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diarization_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    cluster_fingerprints: Fps,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    people: Fps,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    line_people: BTreeMap<u64, Fps>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<ScopedRecord>,
    #[serde(skip)]
    rows: Option<Arc<JoinedRows>>,
    #[serde(skip)]
    scoped: bool,
    #[serde(skip)]
    disk: Option<(Words, String, String, Box<Self>)>,
}
#[derive(Deserialize, Serialize)]
struct FirstJoinBackup {
    previous: String,
    target_hash: String,
}
fn transcript_hash(folder: &Path) -> Option<String> {
    file_reads::read(
        &folder.join("english-transcript.md"),
        super::live::ROLLING_MAX_BYTES,
    )
    .ok()
    .map(|b| blake3::hash(&b).to_hex().to_string())
}
fn read_first_join_backup(folder: &Path) -> io::Result<Option<FirstJoinBackup>> {
    let bytes = match file_reads::read(&folder.join(FIRST_JOIN_BACKUP), 4 * 1024 * 1024) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
fn remove_first_join_backup(folder: &Path) -> io::Result<()> {
    match std::fs::remove_file(folder.join(FIRST_JOIN_BACKUP)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
fn recover_first_join(folder: &Path) -> io::Result<()> {
    let Some(backup) = read_first_join_backup(folder)? else {
        return Ok(());
    };
    if transcript_hash(folder).as_deref() != Some(backup.target_hash.as_str()) {
        store_io::atomic_write(&folder.join(FILE), backup.previous.as_bytes())?;
    }
    remove_first_join_backup(folder)
}
impl Labels {
    /// A missing or unreadable file leaves the recorded labels as they are.
    pub(crate) fn load(folder: &Path) -> Self {
        let (st, hex) = (super::state_dir(), super::meetings_dir());
        Self::load_in((&st, &hex), folder)
    }
    pub(crate) fn load_in((st, hex): Dirs<'_>, folder: &Path) -> Self {
        let id = part_id(folder, st);
        let expected_uuid = id.and_then(|id| expected_meeting_uuid(st, None, id));
        Self::read_for_load(folder, id.is_some())
            .unwrap_or_default()
            .with_loaded(id.is_some(), expected_uuid.as_deref(), || {
                let (pair, rows) = read_pair((st, hex), folder, id, None).ok()?;
                Some((pair, rows.map(Arc::new)))
            })
    }
    fn is_scoped(&self) -> bool {
        self.schema >= SCHEMA_SCOPED || !self.scopes.is_empty()
    }
    fn matches_meeting(&self, expected: Option<&str>) -> bool {
        !self.is_scoped()
            || self
                .meeting_uuid
                .as_deref()
                .is_none_or(|saved| expected == Some(saved))
    }
    fn with_loaded(
        mut self,
        joined: bool,
        expected_uuid: Option<&str>,
        load: impl FnOnce() -> Option<LoadedPair>,
    ) -> Self {
        if self.is_scoped() && (!joined || !self.matches_meeting(expected_uuid)) {
            return Self::default();
        }
        if !joined {
            if let Some(((raw, rec), _)) = (!self.is_empty())
                .then(load)
                .flatten()
                .filter(|((r, _), _)| !r.is_empty())
            {
                let orig = Box::new(self.clone());
                self.sync(&raw, &rec);
                self.disk = Some((Words::of(&raw), raw, rec, orig));
            }
            return self;
        }
        self.scoped = true;
        if self.is_empty() {
            return self;
        }
        let Some(((raw, rec), Some(rows))) = load().filter(|((r, _), _)| !r.is_empty()) else {
            self.clear_legacy();
            self.scopes.clear();
            return self;
        };
        let orig = Box::new(self.clone());
        if self.schema < SCHEMA_SCOPED {
            if self.check_legacy_tokens(|| Ok(&raw)).is_err() {
                self.clear_legacy();
                self.scopes.clear();
                return self;
            }
            self.migrate_to_scopes(&raw, &rec, &rows);
        } else {
            self.sync_scoped(&raw, &rec, &rows);
        }
        self.rows = Some(rows);
        self.disk = Some((Words::of(&raw), raw, rec, orig));
        self
    }
    fn clear_legacy(&mut self) {
        self.names.clear();
        self.lines.clear();
        self.people.clear();
        self.line_people.clear();
        self.cluster_fingerprints.clear();
    }
    fn read(folder: &Path) -> io::Result<Self> {
        Self::read_supported(folder, SCHEMA)
    }
    fn read_for_load(folder: &Path, joined: bool) -> io::Result<Self> {
        if joined
            && let Some(backup) = read_first_join_backup(folder)?
            && transcript_hash(folder).as_deref() != Some(backup.target_hash.as_str())
        {
            return Self::read_bytes(backup.previous.as_bytes());
        }
        Self::read(folder)
    }
    fn read_bytes(bytes: &[u8]) -> io::Result<Self> {
        Self::read_bytes_supported(bytes, SCHEMA)
    }
    fn read_bytes_supported(bytes: &[u8], max_schema: u32) -> io::Result<Self> {
        if serde_json::from_slice::<SchemaHeader>(bytes)?.schema > max_schema {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "schema"));
        }
        let labels: Self = serde_json::from_slice(bytes)?;
        validate_schema(&labels)?;
        Ok(labels)
    }
    fn read_supported(folder: &Path, max_schema: u32) -> io::Result<Self> {
        let bytes = match file_reads::read(&folder.join(FILE), 4 * 1024 * 1024) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        Self::read_bytes_supported(&bytes, max_schema)
    }
    fn write_schema(&self) -> u32 {
        if self
            .cluster_fingerprints
            .keys()
            .any(|k| speakers::needs_escape(k))
        {
            3
        } else {
            2
        }
    }
    fn check_legacy_tokens<S: AsRef<str>>(
        &self,
        raw: impl FnOnce() -> io::Result<S>,
    ) -> io::Result<()> {
        if self.schema >= 3 {
            return Ok(());
        }
        let saved: std::collections::BTreeSet<_> = self
            .names
            .keys()
            .chain(self.people.keys())
            .chain(
                self.lines
                    .values()
                    .chain(self.line_people.values())
                    .flat_map(|m| m.keys()),
            )
            .filter(|k| speakers::needs_escape(k))
            .map(String::as_str)
            .collect();
        if saved.is_empty() {
            return Ok(());
        }
        for line in raw()?.as_ref().lines() {
            let Some((_, range)) = split_line(line) else {
                continue;
            };
            let token = &line[range];
            let old = token.replace('_', " ");
            if saved.contains(old.as_str()) && speakers::read_timed_label(token) != old {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ambiguous legacy speaker",
                ));
            }
        }
        Ok(())
    }
    fn save(&mut self, folder: &Path) -> io::Result<()> {
        if self.scoped {
            self.schema = SCHEMA_SCOPED;
            self.clear_legacy();
            self.scopes
                .retain(|r| r.whole.is_some() || !r.lines.is_empty());
            return store_io::write(&folder.join(FILE), self);
        }
        if self.schema >= SCHEMA_SCOPED || !self.scopes.is_empty() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "schema"));
        }
        self.schema = self.write_schema();
        self.lines.retain(|_, m| !m.is_empty());
        self.line_people.retain(|_, m| !m.is_empty());
        store_io::write(&folder.join(FILE), self)
    }
    /// Earlier readers turned literal underscores into spaces. Only move a saved
    /// key when its lines still identify the same speaker. Schema 1 had no
    /// fingerprints, so only an unambiguous spelling can recover its names.
    fn migrate_recorded_keys(&mut self, live: &Fps, raw: &str, rec: &str) {
        let legacy = std::cell::LazyCell::new(|| cluster_fps_with_spelling(raw, rec, true));
        let mut aliases = BTreeMap::new();
        for key in live.keys().filter(|k| k.contains('_')) {
            let old = key.replace('_', " ");
            if !live.contains_key(&old) && !self.cluster_fingerprints.contains_key(key) {
                aliases
                    .entry(old)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(key));
            }
        }
        for (old, key) in aliases {
            let Some(key) = key else { continue };
            let matched = self.cluster_fingerprints.get(&old).is_some_and(|saved| {
                live.get(key) == Some(saved) || legacy.get(key) == Some(saved)
            });
            if !matched && (self.schema >= 2 || !self.cluster_fingerprints.is_empty()) {
                continue;
            }
            let move_key = |map: &mut Fps| {
                if let Some(value) = map.remove(&old) {
                    map.entry(key.clone()).or_insert(value);
                }
            };
            move_key(&mut self.names);
            self.lines.values_mut().for_each(move_key);
            if matched {
                self.cluster_fingerprints.remove(&old);
                self.cluster_fingerprints
                    .insert(key.clone(), live[key].clone());
                move_key(&mut self.people);
                self.line_people.values_mut().for_each(move_key);
            }
        }
    }
    fn sync(&mut self, raw: &str, rec: &str) -> (bool, Fps) {
        let (live, d) = (cluster_fps(raw, rec), Diarization::of(raw).hex());
        self.migrate_recorded_keys(&live, raw, rec);
        let (w, cf) = (Words::of(raw).hex(), &self.cluster_fingerprints);
        let wd = self.words_fingerprint.as_deref().is_some_and(|f| f != w);
        let df = self.diarization_fingerprint.as_deref();
        let dd = df.is_some_and(|f| f != d) || cf.iter().any(|(k, f)| live.get(k) != Some(f));
        if dd {
            let old = std::mem::take(&mut self.cluster_fingerprints);
            self.reconcile(&old, &live, !wd);
            (self.diarization_fingerprint, self.cluster_fingerprints) = (Some(d), live.clone());
        } else if wd {
            (self.lines, self.line_people) = Default::default();
        }
        self.words_fingerprint = wd.then_some(w).or_else(|| self.words_fingerprint.take());
        (dd || wd, live)
    }
    fn reconcile(&mut self, old: &Fps, new: &Fps, keep: bool) {
        let same = |k: &String| old.get(k).is_some_and(|f| new.get(k) == Some(f));
        let diar = old.keys().chain(new.keys()).any(|k| speakers::hex_id(k));
        let ok = |k: &String, emp: bool| {
            (diar && same(k)) || (!diar && !speakers::hex_id(k) && (new.contains_key(k) || emp))
        };
        let legacy = |k: &String| {
            let number = speakers::hex_id(k) || speakers::is_number_label(k);
            !number && new.contains_key(k) && !self.people.contains_key(k)
        };
        self.names.retain(|k, _| ok(k, old.is_empty()) || legacy(k));
        self.people.retain(|k, _| ok(k, false));
        for map in [&mut self.lines, &mut self.line_people] {
            map.retain(|_, m| {
                m.retain(|k, _| keep && same(k));
                !m.is_empty()
            });
        }
    }
    fn sync_scoped(&mut self, raw: &str, rec: &str, table: &JoinedRows) -> bool {
        let (w, d) = (Words::of(rec).hex(), Diarization::of(raw).hex());
        let wd = self.words_fingerprint.as_deref().is_some_and(|f| f != w);
        let before = self.scopes.clone();
        self.reconcile_scopes(table, !wd);
        let changed = self.scopes != before || self.diarization_fingerprint.as_deref() != Some(&d);
        (self.diarization_fingerprint, self.words_fingerprint) = (Some(d), Some(w));
        changed || wd
    }
    fn reconcile_scopes(&mut self, table: &JoinedRows, keep_lines: bool) {
        let (live, buckets) = (scope_fps(table), scope_buckets(table));
        self.scopes.retain_mut(|rec| {
            let id = (rec.part_id.clone(), rec.speaker.clone());
            if live.get(&id).is_none_or(|fp| fp != &rec.fingerprint) {
                return false;
            }
            let mut drop_whole = false;
            rec.lines.retain(|sec, entry| {
                let keep = keep_lines && buckets.get(&id).is_some_and(|s| s.contains(sec));
                drop_whole |= !keep && matches!(entry, Entry::RecordedMask);
                keep
            });
            if drop_whole {
                rec.whole = None;
            }
            rec.whole.is_some() || !rec.lines.is_empty()
        });
    }
    fn migrate_to_scopes(&mut self, raw: &str, rec: &str, table: &JoinedRows) {
        let old_n = std::mem::take(&mut self.names);
        let old_p = std::mem::take(&mut self.people);
        let old_l = std::mem::take(&mut self.lines);
        let old_lp = std::mem::take(&mut self.line_people);
        let old_fps = std::mem::take(&mut self.cluster_fingerprints);
        self.scopes.clear();
        if self.schema < 2 || old_fps.is_empty() {
            return;
        }
        let (live_old, live_new) = (cluster_fps(raw, rec), scope_fps(table));
        let intact = self.words_fingerprint.as_deref() == Some(Words::of(rec).hex().as_str())
            && self.diarization_fingerprint.as_deref() == Some(Diarization::of(raw).hex().as_str());
        let (mut out, mut drop_masks) = (BTreeMap::new(), std::collections::BTreeSet::new());
        let wsh = |r: &JoinedRow| old_n.contains_key(&r.raw) || old_p.contains_key(&r.raw);
        let mut add = |sec: Option<u64>, nm: &Fps, pm: &Fps| {
            let lsh = |r: &JoinedRow| {
                wsh(r) || (sec.is_some() && (nm.contains_key(&r.raw) || pm.contains_key(&r.raw)))
            };
            for k in nm
                .keys()
                .chain(pm.keys())
                .collect::<std::collections::BTreeSet<_>>()
            {
                let (name, person) = (nm.get(k), pm.get(k));
                let ok_k = !k.is_empty()
                    && !k.contains('\u{001f}')
                    && old_fps.get(k).is_some_and(|f| live_old.get(k) == Some(f));
                let sid = ((sec.is_none() || intact) && ok_k)
                    .then(|| {
                        unique_scope_row(
                            table
                                .rows
                                .iter()
                                .filter(|r| sec.is_none_or(|s| r.second == s)),
                            |r| {
                                if speakers::hex_id(k) {
                                    r.raw == *k
                                } else {
                                    r.recorded == *k && !lsh(r)
                                }
                            },
                        )
                    })
                    .flatten()
                    .map(JoinedRow::scope_id)
                    .filter(|id| live_new.contains_key(id));
                let Some(sid) = sid else {
                    if sec.is_some() && person.is_none() && name.is_some() {
                        drop_masks.insert(k.clone());
                    }
                    continue;
                };
                let rows = || {
                    table
                        .rows
                        .iter()
                        .filter(|r| sec.is_none_or(|s| r.second == s) && r.scope_id() == sid)
                };
                let entry = if sec.is_some()
                    && person.is_none()
                    && name.is_some_and(|n| rows().all(|r| r.recorded == *n))
                {
                    Entry::RecordedMask
                } else if let Some(n) = name
                    .cloned()
                    .or_else(|| person.and_then(|_| rows().next().map(|r| r.recorded.clone())))
                    .filter(|n| !n.is_empty())
                {
                    Entry::Named {
                        name: n,
                        person: person.cloned(),
                    }
                } else {
                    continue;
                };
                let slot = scope_slot(&mut out, &live_new, &sid);
                match sec {
                    None => slot.whole = Some(entry),
                    Some(s) => {
                        slot.lines.insert(s, entry);
                    }
                }
            }
        };
        add(None, &old_n, &old_p);
        let empty = Fps::new();
        if intact {
            let secs: std::collections::BTreeSet<_> =
                old_l.keys().chain(old_lp.keys()).copied().collect();
            for s in secs {
                add(
                    Some(s),
                    old_l.get(&s).unwrap_or(&empty),
                    old_lp.get(&s).unwrap_or(&empty),
                );
            }
        } else {
            for (s, m) in &old_l {
                let pm = old_lp.get(s);
                for k in m.keys().filter(|k| pm.is_none_or(|p| !p.contains_key(*k))) {
                    drop_masks.insert(k.clone());
                }
            }
        }
        for r in out.values_mut().filter(|_| !drop_masks.is_empty()) {
            if drop_masks.contains(r.speaker.token())
                || table.rows.iter().any(|w| {
                    w.part_id == r.part_id
                        && w.speaker_key() == r.speaker
                        && drop_masks.contains(&w.recorded)
                })
            {
                r.whole = None;
            }
        }
        out.retain(|_, r| r.whole.is_some() || !r.lines.is_empty());
        self.scopes = out.into_values().collect();
    }
    fn apply_scoped_edit(
        &mut self,
        table: &JoinedRows,
        t: &Target,
        c: &Change,
        person: Option<&str>,
        err: &str,
    ) -> Result<(), String> {
        let filter = t.scope.as_ref().map(|s| s.row.scope_id());
        let secs = match c {
            Change::Lines(s, _) | Change::ResetLines(s) => Some(s),
            _ => None,
        };
        if let Some(scope) = t.scope.as_ref() {
            let Some(row) = table.rows.get(scope.row.index) else {
                return Err(err.into());
            };
            if self.shown_scoped(row.second, &row.part_id, &row.speaker_key(), &row.recorded)
                != t.shown
            {
                return Err(err.into());
            }
        }
        let matched: Vec<usize> = table
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                filter.as_ref().is_none_or(|f| r.scope_id() == *f)
                    && secs.is_none_or(|s| s.contains(&r.second))
                    && self.shown_scoped(r.second, &r.part_id, &r.speaker_key(), &r.recorded)
                        == t.shown
            })
            .map(|(i, _)| i)
            .collect();
        if matched.is_empty() {
            return Err(err.into());
        }
        let (mut buckets, mut inherited) = (
            std::collections::BTreeSet::new(),
            std::collections::BTreeSet::new(),
        );
        for &i in &matched {
            let r = &table.rows[i];
            let sid = r.scope_id();
            if secs.is_some()
                || self.scopes.iter().any(|s| {
                    s.part_id == sid.0 && s.speaker == sid.1 && s.lines.contains_key(&r.second)
                })
            {
                buckets.insert((sid, r.second));
            } else {
                inherited.insert(sid);
            }
        }
        if buckets.iter().any(|(sid, sec)| {
            table
                .rows
                .iter()
                .enumerate()
                .any(|(j, r)| r.second == *sec && r.scope_id() == *sid && !matched.contains(&j))
        }) {
            return Err(err.into());
        }
        let live_fps = scope_fps(table);
        let mut map: BTreeMap<ScopeId, ScopedRecord> = std::mem::take(&mut self.scopes)
            .into_iter()
            .map(|r| ((r.part_id.clone(), r.speaker.clone()), r))
            .collect();
        let named = |to: &str| Entry::Named {
            name: to.to_owned(),
            person: person.map(str::to_owned),
        };
        match c {
            Change::Everywhere(to) => {
                for sid in &inherited {
                    scope_slot(&mut map, &live_fps, sid).whole = Some(named(to));
                }
                for (sid, sec) in &buckets {
                    scope_slot(&mut map, &live_fps, sid)
                        .lines
                        .insert(*sec, named(to));
                }
            }
            Change::Lines(_, to) => {
                for (sid, sec) in &buckets {
                    let all_rec = table
                        .rows
                        .iter()
                        .filter(|r| r.second == *sec && r.scope_id() == *sid)
                        .all(|r| r.recorded == *to);
                    let rec = scope_slot(&mut map, &live_fps, sid);
                    if person.is_none() && all_rec {
                        mask_or_remove(rec, *sec);
                    } else {
                        rec.lines.insert(*sec, named(to));
                    }
                }
            }
            Change::Reset | Change::ResetLines(_) => {
                for sid in inherited.iter().filter(|_| matches!(c, Change::Reset)) {
                    if let Some(rec) = map.get_mut(sid)
                        && matches!(&rec.whole, Some(Entry::Named { name, .. }) if name == &t.shown)
                    {
                        rec.whole = None;
                    }
                }
                for (sid, sec) in &buckets {
                    if let Some(rec) = map.get_mut(sid) {
                        mask_or_remove(rec, *sec);
                    }
                }
                map.values_mut()
                    .filter(|r| r.whole.is_none())
                    .for_each(|r| r.lines.retain(|_, e| !matches!(e, Entry::RecordedMask)));
            }
        }
        self.scopes = map
            .into_values()
            .filter(|r| r.whole.is_some() || !r.lines.is_empty())
            .collect();
        Ok(())
    }
    /// Keeps whole-speaker names and matching cluster `person_id` links; drops line overrides.
    /// A speaker for whom `kept` is false loses both.
    pub(crate) fn without_lines(
        dir: &Path,
        n: Option<&Strs>,
        kept: impl Fn(&str) -> bool,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut l = Self::read(dir)?;
        let (st, hex) = (super::state_dir(), super::meetings_dir());
        let id = part_id(dir, &st);
        if l.schema >= SCHEMA_SCOPED || id.is_some() {
            l.scoped = true;
            match (raw_and_recorded((&st, &hex), dir, id).ok(), n) {
                (Some(((old_raw, old_rec), Some(rows))), Some((new_raw, _)))
                    if new_raw == &old_raw =>
                {
                    if l.schema < SCHEMA_SCOPED {
                        l.check_legacy_tokens(|| Ok(&old_raw))?;
                        l.migrate_to_scopes(&old_raw, &old_rec, &rows);
                    }
                    l.reconcile_scopes(&rows, false);
                    l.scopes.retain(|r| kept(r.speaker.token()));
                }
                _ => l.scopes.clear(),
            }
            l.clear_legacy();
            l.schema = SCHEMA_SCOPED;
            l.words_fingerprint = n.map(|(r, _)| Words::of(r).hex());
            l.diarization_fingerprint = n.map(|(r, _)| Diarization::of(r).hex());
            return Ok((!l.is_empty())
                .then(|| serde_json::to_vec_pretty(&l))
                .transpose()?);
        }
        l.check_legacy_tokens(|| {
            load_pair(dir)
                .map(|(raw, _)| raw)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
        })?;
        let new = n.map(|(r, c)| cluster_fps(r, c)).unwrap_or_default();
        if let Some((raw, rec)) = n {
            l.migrate_recorded_keys(&new, raw, rec);
        }
        let old = Some(std::mem::take(&mut l.cluster_fingerprints)).filter(|m| !m.is_empty());
        let f = |(r, c): Strs| cluster_fps(&r, &c);
        let old = old.or_else(|| load_pair(dir).map(f)).unwrap_or_default();
        l.reconcile(&old, &new, false);
        l.names.retain(|k, _| kept(k));
        l.people.retain(|k, _| kept(k));
        l.words_fingerprint = n.map(|(r, _)| Words::of(r).hex());
        l.diarization_fingerprint = n.map(|(r, _)| Diarization::of(r).hex());
        l.cluster_fingerprints = new;
        l.schema = l.write_schema();
        let b = (!l.is_empty()).then(|| serde_json::to_vec_pretty(&l));
        Ok(b.transpose()?)
    }
    pub(crate) fn is_empty(&self) -> bool {
        let whole = self.names.is_empty() && self.people.is_empty();
        whole && self.lines.is_empty() && self.line_people.is_empty() && self.scopes.is_empty()
    }
    fn has_given_name(&self, shown: &str) -> bool {
        let hit = |e: &Entry| matches!(e, Entry::Named { name, .. } if name == shown);
        self.names.values().any(|n| n == shown)
            || self.lines.values().any(|m| m.values().any(|n| n == shown))
            || self
                .scopes
                .iter()
                .any(|s| s.whole.as_ref().is_some_and(hit) || s.lines.values().any(hit))
    }
    fn resolve_scoped(&self, sec: Option<u64>, part_id: &str, sp: &SpeakerKey) -> Option<&Entry> {
        let s = self
            .scopes
            .iter()
            .find(|s| s.part_id == part_id && &s.speaker == sp)?;
        sec.and_then(|sec| s.lines.get(&sec)).or(s.whole.as_ref())
    }
    fn shown_scoped<'a, 'b>(
        &'a self,
        sec: u64,
        part_id: &str,
        sp: &SpeakerKey,
        rec: &'b str,
    ) -> &'b str
    where
        'a: 'b,
    {
        match self.resolve_scoped(Some(sec), part_id, sp) {
            Some(Entry::Named { name, .. }) => name,
            _ => rec,
        }
    }
    fn person_scoped(&self, sec: Option<u64>, part_id: &str, sp: &SpeakerKey) -> Option<String> {
        match self.resolve_scoped(sec, part_id, sp) {
            Some(Entry::Named { person, .. }) => person.clone(),
            _ => None,
        }
    }
    fn shown<'a>(&'a self, sec: u64, raw: Option<&str>, rec: &'a str) -> &'a str {
        if self.scoped {
            return rec;
        }
        let (id, lm) = (raw.filter(|id| speakers::hex_id(id)), self.lines.get(&sec));
        let get = |m: &'a Fps| id.and_then(|k| m.get(k)).or_else(|| m.get(rec));
        let hit = lm.and_then(get).or_else(|| get(&self.names));
        hit.map_or(rec, String::as_str)
    }
    /// Applies the names to a saved transcript whose recorded speakers are already resolved.
    pub(crate) fn render(&self, raw: String) -> String {
        if self.scoped {
            return self.apply_scoped(raw);
        }
        if self.disk.is_none() && self.is_empty() {
            return raw;
        }
        let (w, rl) = (Words::of(&raw), raw_lines(&raw, 1000));
        let hex = rl.iter().any(|(_, s)| speakers::hex_id(s));
        match &self.disk {
            Some((dw, d, r, o)) if *dw == w && *r != raw => o.render_with_raw(d, raw),
            Some((dw, d, _, _)) if *dw == w || !hex => self.apply_aligned(Some(d), raw),
            Some((_, _, _, o)) => o.render_with_raw(&raw.clone(), raw),
            None => self.render_with_raw(&raw.clone(), raw),
        }
    }
    /// Applies the names using the pre-resolution transcript so raw `sN` clusters stay distinct.
    pub(crate) fn render_with_raw(&self, raw: &str, resolved: String) -> String {
        if self.scoped {
            return self.apply_scoped(resolved);
        }
        let mut active = Cow::Borrowed(self);
        let fp = self.diarization_fingerprint.is_some() || self.words_fingerprint.is_some();
        if !self.is_empty() && (fp || !self.cluster_fingerprints.is_empty()) {
            active.to_mut().sync(raw, &resolved);
        }
        active.apply_aligned((raw != resolved).then_some(raw), resolved)
    }
    fn apply_scoped(&self, resolved: String) -> String {
        let Some(table) = self.rows.as_ref().filter(|_| !self.scopes.is_empty()) else {
            return resolved;
        };
        let mut by_ms: BTreeMap<u64, (Vec<&JoinedRow>, usize, usize)> = BTreeMap::new();
        table
            .rows
            .iter()
            .for_each(|r| by_ms.entry(r.ms).or_default().0.push(r));
        resolved
            .split_inclusive('\n')
            .filter_map(split_line)
            .for_each(|(ms, _)| by_ms.entry(ms).or_default().2 += 1);
        let mut out = String::with_capacity(resolved.len());
        for line in resolved.split_inclusive('\n') {
            let Some((ms, r)) = split_line(line) else {
                out.push_str(line);
                continue;
            };
            let rec = speakers::read_timed_label(&line[r.clone()]);
            let pred = |c: &JoinedRow| {
                if speakers::hex_id(&rec) {
                    c.raw == rec
                } else {
                    c.recorded == rec
                }
            };
            let row = by_ms.get_mut(&ms).and_then(|(rows, cursor, rc)| {
                if rows.len() == *rc {
                    let c = rows.get(*cursor).copied()?;
                    *cursor += 1;
                    pred(c).then_some(c)
                } else {
                    unique_scope_row(rows.iter().copied(), pred)
                }
            });
            let shown = row.map_or(rec.as_str(), |c| {
                self.shown_scoped(c.second, &c.part_id, &c.speaker_key(), &c.recorded)
            });
            out.push_str(&format!(
                "{}{}{}",
                &line[..r.start],
                speakers::timed_label(shown),
                &line[r.end..]
            ));
        }
        out
    }
    fn apply_aligned(&self, raw: Option<&str>, resolved: String) -> String {
        if self.is_empty() {
            return resolved;
        }
        let mut al: BTreeMap<u64, (Vec<String>, usize, usize)> = BTreeMap::new();
        for (ms, sp) in raw.into_iter().flat_map(|r| raw_lines(r, 1)) {
            al.entry(ms).or_default().0.push(sp);
        }
        for (ms, _) in resolved.split_inclusive('\n').filter_map(split_line) {
            al.entry(ms).or_default().2 += 1;
        }
        let mut out = String::with_capacity(resolved.len());
        for line in resolved.split_inclusive('\n') {
            let Some((ms, r)) = split_line(line) else {
                out.push_str(line);
                continue;
            };
            let rec = speakers::read_timed_label(&line[r.clone()]);
            let raw = speakers::hex_id(&rec);
            let slot = al.get_mut(&ms).and_then(|(vs, i, rc)| {
                let f = vs.get(*i)?;
                let same = vs.len() == *rc || vs.iter().all(|s| s == f);
                ((raw && f == &rec) || (!raw && same)).then(|| (*i += 1, f.as_str()).1)
            });
            let sp = raw.then_some(rec.as_str()).or(slot);
            let w = speakers::timed_label(self.shown(ms / 1000, sp, &rec));
            out.push_str(&format!("{}{w}{}", &line[..r.start], &line[r.end..]));
        }
        out
    }
    /// Applies the names to a language-routed transcript, whose chunks keep their own times.
    pub(crate) fn apply_routed(&self, transcript: &mut super::meeting_router::Transcript) {
        if self.is_empty() {
            return;
        }
        if self.scoped {
            let Some(table) = self.rows.as_ref().filter(|_| !self.scopes.is_empty()) else {
                return;
            };
            let by_id = BTreeMap::from_iter(transcript.baseline.iter().map(|b| (b.id.as_str(), b)));
            for src in transcript.segments.iter_mut().flat_map(|s| &mut s.sources) {
                let c = &mut src.chunk;
                if let Some(base) = by_id.get(c.id.as_str()).copied()
                    && let Some(row) = unique_scope_row(
                        table
                            .rows
                            .iter()
                            .filter(|r| r.ms == (base.start * 1000.0).round() as u64),
                        |r| match base.speaker.as_deref() {
                            Some(id) if speakers::hex_id(id) => r.raw == id,
                            Some(rec) => r.recorded == rec,
                            None => false,
                        },
                    )
                {
                    let rec = c
                        .speaker
                        .as_deref()
                        .filter(|s| !speakers::hex_id(s))
                        .unwrap_or(&row.recorded);
                    let shown =
                        self.shown_scoped(row.second, &row.part_id, &row.speaker_key(), rec);
                    if shown != rec {
                        let name = shown.to_owned();
                        c.speaker = Some(name);
                    }
                }
            }
            return;
        }
        let (mut by_id, mut by_tr) = (BTreeMap::new(), BTreeMap::<&str, Vec<(&Chunk, f64)>>::new());
        for b in &transcript.baseline {
            by_id.insert(b.id.as_str(), b.speaker.as_deref());
            by_tr.entry(&b.track).or_default().push((b, b.end));
        }
        for v in by_tr.values_mut() {
            v.sort_by(|a, b| a.0.start.total_cmp(&b.0.start));
            v.iter_mut()
                .fold(f64::NEG_INFINITY, |h, (b, m)| (*m = h.max(b.end), *m).1);
        }
        for src in transcript.segments.iter_mut().flat_map(|s| &mut s.sources) {
            let c = &mut src.chunk;
            let exact = by_id.get(c.id.as_str()).copied().flatten();
            let sp = exact.or_else(|| overlap_sp(by_tr.get(c.track.as_str())?, c));
            let sp = sp.or(c.speaker.as_deref()).filter(|s| speakers::hex_id(s));
            let sec = c.start as u64;
            let rec = match c.speaker.as_deref() {
                Some(s)
                    if sp.is_none()
                        && s.contains('_')
                        && !self.cluster_fingerprints.contains_key(s)
                        && !self.names.contains_key(s)
                        && !self.lines.get(&sec).is_some_and(|m| m.contains_key(s)) =>
                {
                    s.replace('_', " ")
                }
                Some(s) if !speakers::hex_id(s) => s.to_owned(),
                _ if c.track == "microphone" => "You".into(),
                _ => "Them".into(),
            };
            let s = self.shown(sec, sp, &rec);
            c.speaker = (s != rec)
                .then(|| s.to_owned())
                .or_else(|| c.speaker.take());
        }
    }
    fn has_shown(&self, ls: Pairs<'_>, shown: &str, want: Option<&str>, skip_ov: bool) -> bool {
        ls.1.iter().enumerate().any(|(i, (sec, r))| {
            let sp = raw_at(Some(ls.0), i, *sec, r);
            let id = sp.filter(|id| speakers::hex_id(id));
            let has = |m: &Fps| id.is_some_and(|k| m.contains_key(k)) || m.contains_key(r);
            let ov = skip_ov && self.lines.get(sec).is_some_and(has);
            !ov && want.is_none_or(|w| sp == Some(w)) && self.shown(*sec, sp, r) == shown
        })
    }
    fn patch_rec(&mut self, ls: Pairs<'_>, (from, w): (&str, &str), (to, p): OptPair<'_>) {
        for (i, (sec, r)) in ls.1.iter().enumerate() {
            let raw = raw_at(Some(ls.0), i, *sec, r) == Some(w);
            let has = |m: &Fps| !m.contains_key(w) && m.get(r).is_some_and(|n| n == from);
            if !raw || !self.lines.get(sec).is_some_and(has) {
                continue;
            }
            let sh = ls.1.iter().enumerate().any(|(j, (s2, r2))| {
                *s2 == *sec && r2 == r && raw_at(Some(ls.0), j, *s2, r2) != Some(w)
            });
            if !sh {
                self.lines.get_mut(sec).and_then(|m| m.remove(r));
                self.line_people.get_mut(sec).and_then(|m| m.remove(r));
            }
            let keep = sh || self.names.contains_key(w) || self.names.contains_key(r);
            let val = to.or_else(|| keep.then_some(r.as_str()));
            set_opt(self.lines.entry(*sec).or_default(), w, val);
            set_opt(self.line_people.entry(*sec).or_default(), w, p);
        }
    }
    fn rename(&mut self, lines: Pairs<'_>, t: &Target, to: &str, person: Option<&str>) {
        let (from, want) = (t.shown.as_str(), t.raw_speaker.as_deref());
        let patch = |names: &mut Fps, people: &mut Fps| {
            for (k, n) in names {
                if n == from && want.is_none_or(|w| k == w) {
                    *n = to.to_owned();
                    set_opt(people, k, person);
                }
            }
        };
        patch(&mut self.names, &mut self.people);
        for (sec, m) in &mut self.lines {
            patch(m, self.line_people.entry(*sec).or_default());
        }
        if let Some(w) = want {
            self.patch_rec(lines, (from, w), (Some(to), person));
        }
        let k = want.unwrap_or(from);
        if self.has_shown(lines, from, want, true) {
            if want.is_some_and(|w| multi_rec(lines, w)) {
                self.name_lines(lines, t, (&(0..=u64::MAX), Some(to), person));
            } else if !self.names.contains_key(k) {
                self.names.insert(k.to_owned(), to.to_owned());
                set_opt(&mut self.people, k, person);
            }
        }
        self.names
            .retain(|r, n| r != n || self.people.contains_key(r));
    }
    fn name_lines(&mut self, ls: Pairs<'_>, t: &Target, (secs, to_opt, p): LineEdit<'_>) -> bool {
        let (mut found, want) = (false, t.raw_speaker.as_deref());
        for (i, (sec, label)) in ls.1.iter().enumerate() {
            let sp = raw_at(Some(ls.0), i, *sec, label);
            let skip = want.is_some_and(|w| sp != Some(w)) || !secs.contains(sec);
            if skip || self.shown(*sec, sp, label) != t.shown {
                continue;
            }
            found = true;
            let owned = sp.filter(|id| {
                let has = |m: &Fps| m.contains_key(*id);
                speakers::hex_id(id) && (has(&self.names) || self.lines.get(sec).is_some_and(has))
            });
            let (key, to) = (want.or(owned).unwrap_or(label), to_opt.unwrap_or(label));
            let fall = key != label && self.lines.get(sec).is_some_and(|m| m.contains_key(label));
            let named = self.names.contains_key(key) || self.names.contains_key(label);
            let keep = p.is_some() || label != to || fall || named;
            set_opt(self.lines.entry(*sec).or_default(), key, keep.then_some(to));
            set_opt(self.line_people.entry(*sec).or_default(), key, p);
        }
        found
    }
    fn reset(&mut self, lines: Pairs<'_>, t: &Target) {
        let (shown, want) = (t.shown.as_str(), t.raw_speaker.as_deref());
        let hit = |k: &String, n: &String| n == shown && want.is_none_or(|w| k == w);
        let rec_for = |sec: u64, k: &str| -> String {
            let mut ps = lines.0.iter().zip(lines.1).filter(|((_, sp), _)| sp == k);
            let at = ps.clone().find(|((s, _), _)| *s == sec);
            let def = if speakers::hex_id(k) { "Them" } else { k };
            at.or_else(|| ps.next()).map_or(def, |(_, (_, r))| r).into()
        };
        let keep_key = |(k, n): (&String, &String)| (!hit(k, n)).then(|| k.clone());
        let kept: Vec<_> = self.names.iter().filter_map(keep_key).collect();
        self.names.retain(|k, n| {
            let rec = rec_for(u64::MAX, k);
            if hit(k, n) {
                self.people.remove(k);
                let keep = speakers::hex_id(k) && kept.contains(&rec);
                return keep.then(|| *n = rec).is_some();
            }
            *n != rec || !speakers::hex_id(k) || kept.contains(&rec) || self.people.contains_key(k)
        });
        let raw_n = |s, k: &str| {
            !speakers::hex_id(k)
                && lines.0.iter().zip(lines.1).any(|((t, p), (_, r))| {
                    *t == s && r == k && speakers::hex_id(p) && self.names.contains_key(p)
                })
        };
        for (sec, names) in &mut self.lines {
            let mut ppl = self.line_people.get_mut(sec);
            let kept_l: Vec<_> = names.iter().filter_map(keep_key).collect();
            names.retain(|k, n| {
                let rec = rec_for(*sec, k);
                let fall = (speakers::hex_id(k) && kept_l.contains(&rec)) || raw_n(*sec, k);
                let keep = fall || self.names.contains_key(k) || self.names.contains_key(&rec);
                if hit(k, n) {
                    ppl.as_deref_mut().and_then(|p| p.remove(k));
                    return keep.then(|| *n = rec).is_some();
                }
                *n != rec || keep || ppl.as_deref().is_some_and(|p| p.contains_key(k))
            });
        }
        if let Some(w) = want {
            self.patch_rec(lines, (shown, w), (None, None));
            let r = rec_for(u64::MAX, w);
            let ok = !self.names.contains_key(w) && self.names.get(&r).is_some_and(|n| n == shown);
            if multi_rec(lines, w) {
                self.name_lines(lines, t, (&(0..=u64::MAX), None, None));
            } else if ok {
                self.names.insert(w.to_owned(), r);
                self.people.remove(w);
            }
        }
    }
}
fn multi_rec(ls: Pairs<'_>, w: &str) -> bool {
    let mut rs = ls.0.iter().zip(ls.1).filter(|((_, sp), _)| sp == w);
    rs.next()
        .is_some_and(|(_, (_, f))| rs.any(|(_, (_, r))| r != f))
}
fn set_opt(map: &mut Fps, key: &str, value: Option<&str>) {
    match value {
        Some(v) => map.insert(key.to_owned(), v.to_owned()),
        None => map.remove(key),
    };
}
fn overlap_sp<'a>(v: &[(&'a Chunk, f64)], c: &Chunk) -> Option<&'a str> {
    let i = v.partition_point(|(b, _)| b.start < c.end);
    let rev = v[..i].iter().rev().take_while(|(_, hi)| *hi > c.start);
    let mut ov = rev.filter(|(b, _)| b.end > c.start);
    let f = ov.next()?.0.speaker.as_deref()?;
    ov.all(|(b, _)| b.speaker.as_deref() == Some(f))
        .then_some(f)
}
fn raw_at<'a>(al: Option<&'a [SpLine]>, i: usize, s: u64, r: &'a str) -> Option<&'a str> {
    let hit = || Some(al?.get(i).filter(|(sec, _)| *sec == s)?.1.as_str());
    speakers::hex_id(r).then_some(r).or_else(hit)
}
fn raw_lines(t: &str, div: u64) -> Vec<SpLine> {
    #[cfg(test)]
    PARSES.set(PARSES.get() + 1);
    let f = |l: &str| split_line(l).map(|(m, r)| (m / div, speakers::read_timed_label(&l[r])));
    t.split_inclusive('\n').filter_map(f).collect()
}
fn cluster_fps(raw: &str, recorded: &str) -> Fps {
    cluster_fps_with_spelling(raw, recorded, false)
}

/// Recreate the old hash input for directly named rows without merging their
/// keys. Seconds, row ordinals and raw cluster IDs still have to match.
fn cluster_fps_with_spelling(raw: &str, recorded: &str, legacy: bool) -> Fps {
    let rec = raw_lines(recorded, 1000);
    let mut by_sp: BTreeMap<_, blake3::Hasher> = BTreeMap::new();
    let mut counts = BTreeMap::<u64, u32>::new();
    for (i, (sec, sp)) in raw_lines(raw, 1000).into_iter().enumerate() {
        let ord = *counts.entry(sec).and_modify(|n| *n += 1).or_insert(0);
        let spelling = if legacy {
            Cow::Owned(sp.replace('_', " "))
        } else {
            Cow::Borrowed(sp.as_str())
        };
        let (b, n) = (spelling.as_bytes(), (spelling.len() as u32).to_le_bytes());
        let mut feed = |k: &str| {
            let h = by_sp.entry(k.to_owned()).or_default();
            h.update(&sec.to_le_bytes()).update(&ord.to_le_bytes());
            h.update(&n).update(b);
        };
        feed(&sp);
        if let Some((_, r)) = rec.get(i).filter(|(s, r)| *s == sec && r != &sp) {
            feed(r);
        }
    }
    let hex = |(k, h): (String, blake3::Hasher)| (k, h.finalize().to_hex().to_string());
    by_sp.into_iter().map(hex).collect()
}
fn split_line(line: &str) -> Option<(u64, Range<usize>)> {
    let open = line.find('[').filter(|&i| line[..i].trim().is_empty())?;
    let (stamp, rest) = line[open + 1..].split_once("] ")?;
    let sec = meetings::seconds(stamp)?;
    let f = stamp.split_once('.').map_or("", |(_, s)| s);
    let f = &f[..f.len().min(3)];
    let frac = f.parse::<u64>().unwrap_or(0) * 10u64.pow(3 - f.len() as u32);
    let ms = sec.saturating_mul(1000).saturating_add(frac);
    let start = line.len() - rest.len();
    let (tok, a) = rest.split_once(' ').unwrap_or((rest, ""));
    let lang = a.starts_with('(') && !tok.ends_with(':');
    let len = lang.then_some(tok.len()).or_else(|| tok.find(':'))?;
    (len > 0).then_some((ms, start..start + len))
}
/// What naming a speaker changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Every line shown as the speaker. Giving a name someone already has merges the two.
    Everywhere(String),
    /// Only the speaker's lines that start in these seconds.
    Lines(RangeInclusive<u64>, String),
    /// Back to the recorded label on every line shown as the speaker.
    Reset,
    /// Back to the recorded label only on the lines that start in these seconds.
    ResetLines(RangeInclusive<u64>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct JoinedRow {
    part_id: String,
    raw: String,
    recorded: String,
    ms: u64,
    second: u64,
    index: usize,
}
impl JoinedRow {
    fn speaker_key(&self) -> SpeakerKey {
        if speakers::hex_id(&self.raw) {
            SpeakerKey::Cluster(self.raw.clone())
        } else {
            SpeakerKey::Recorded(self.recorded.clone())
        }
    }
    fn scope_id(&self) -> ScopeId {
        (self.part_id.clone(), self.speaker_key())
    }
}
fn unique_scope_row<'a>(
    rows: impl IntoIterator<Item = &'a JoinedRow>,
    pred: impl Fn(&JoinedRow) -> bool,
) -> Option<&'a JoinedRow> {
    let mut found: Option<&'a JoinedRow> = None;
    for row in rows.into_iter().filter(|r| pred(r)) {
        if found.is_some_and(|p| p.part_id != row.part_id || p.speaker_key() != row.speaker_key()) {
            return None;
        }
        found = Some(row);
    }
    found
}
fn scope_slot<'a>(
    map: &'a mut BTreeMap<ScopeId, ScopedRecord>,
    fps: &BTreeMap<ScopeId, String>,
    sid: &ScopeId,
) -> &'a mut ScopedRecord {
    map.entry(sid.clone()).or_insert_with(|| ScopedRecord {
        part_id: sid.0.clone(),
        speaker: sid.1.clone(),
        fingerprint: fps[sid].clone(),
        whole: None,
        lines: BTreeMap::new(),
    })
}
fn mask_or_remove(rec: &mut ScopedRecord, sec: u64) {
    if rec.whole.is_some() {
        rec.lines.insert(sec, Entry::RecordedMask);
    } else {
        rec.lines.remove(&sec);
    }
}
fn scope_fps(table: &JoinedRows) -> BTreeMap<ScopeId, String> {
    let (mut by_scope, mut ords): (
        BTreeMap<ScopeId, blake3::Hasher>,
        BTreeMap<(&str, u64), u32>,
    ) = Default::default();
    for r in &table.rows {
        let ord = *ords
            .entry((&r.part_id, r.ms))
            .and_modify(|n| *n += 1)
            .or_insert(0);
        let (rb, cb) = (r.raw.as_bytes(), r.recorded.as_bytes());
        by_scope
            .entry(r.scope_id())
            .or_default()
            .update(&r.ms.to_le_bytes())
            .update(&ord.to_le_bytes())
            .update(&(rb.len() as u32).to_le_bytes())
            .update(rb)
            .update(&(cb.len() as u32).to_le_bytes())
            .update(cb);
    }
    by_scope
        .into_iter()
        .map(|(k, h)| (k, h.finalize().to_hex().to_string()))
        .collect()
}
fn scope_buckets(table: &JoinedRows) -> BTreeMap<ScopeId, std::collections::BTreeSet<u64>> {
    let mut out: BTreeMap<ScopeId, std::collections::BTreeSet<u64>> = BTreeMap::new();
    table.rows.iter().for_each(|r| {
        out.entry(r.scope_id()).or_default().insert(r.second);
    });
    out
}
fn valid_person_id(s: &str) -> bool {
    matches!(s.len(), 1..=128) && s.chars().all(|c| c != ':' && !c.is_control())
}
fn validate_schema(labels: &Labels) -> io::Result<()> {
    let bad = |msg| Err(io::Error::new(io::ErrorKind::InvalidData, msg));
    if labels.schema < SCHEMA_SCOPED {
        return if labels.scopes.is_empty() {
            Ok(())
        } else {
            bad("mixed schema")
        };
    }
    if !labels.names.is_empty()
        || !labels.lines.is_empty()
        || !labels.people.is_empty()
        || !labels.line_people.is_empty()
        || !labels.cluster_fingerprints.is_empty()
    {
        return bad("legacy maps");
    }
    let ok_entry = |e: &Entry, line: bool| match e {
        Entry::Named { name, person } => {
            !name.is_empty() && person.as_deref().is_none_or(valid_person_id)
        }
        Entry::RecordedMask => line,
    };
    let mut seen = std::collections::BTreeSet::new();
    for rec in &labels.scopes {
        let bad_key = rec.part_id.is_empty()
            || rec.fingerprint.is_empty()
            || rec.speaker.token().is_empty()
            || !seen.insert((rec.part_id.as_str(), &rec.speaker));
        if bad_key
            || rec.whole.as_ref().is_some_and(|w| !ok_entry(w, false))
            || rec.lines.values().any(|e| !ok_entry(e, true))
        {
            return bad("bad scope");
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct JoinedRows {
    revision: String,
    rows: Vec<JoinedRow>,
}

/// Clones of a saved view share its line allocation. A reload can have identical
/// words and speakers with a different part boundary, so keep both views distinct.
struct DisplayedRows {
    meeting: String,
    lines: Weak<[meetings::Line]>,
    table: Arc<JoinedRows>,
}

static VIEWS: Mutex<Vec<DisplayedRows>> = Mutex::new(Vec::new());

pub(crate) fn remember_rows(m: &Meeting, table: JoinedRows) {
    if let Ok(mut views) = VIEWS.lock() {
        views.retain(|v| v.lines.strong_count() > 0);
        views.push(DisplayedRows {
            meeting: m.id.clone(),
            lines: Arc::downgrade(&m.lines),
            table: Arc::new(table),
        });
    }
}

fn displayed_rows(m: &Meeting) -> Option<Arc<JoinedRows>> {
    let lines = Arc::downgrade(&m.lines);
    VIEWS
        .lock()
        .ok()?
        .iter()
        .find(|v| v.meeting == m.id && v.lines.ptr_eq(&lines))
        .map(|v| Arc::clone(&v.table))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    meeting: String,
    revision: String,
    row: JoinedRow,
}

impl JoinedRows {
    fn scope(&self, id: &str, index: usize) -> Option<Scope> {
        Some(Scope {
            meeting: id.into(),
            revision: self.revision.clone(),
            row: self.rows.get(index)?.clone(),
        })
    }
}

pub(crate) fn joined_view(
    session: &meeting_parts::Meeting,
    st: &Path,
    hex: &Path,
    raw: &str,
) -> (String, Option<JoinedRows>) {
    let aligned = || {
        let (revision, spans, recorded) = session.pinned_speakers(st, hex, raw)?;
        let mut names = raw_lines(&recorded, 1).into_iter();
        let mut rows = Vec::new();
        let mut start = 0;
        for (part_id, end) in spans {
            let part = raw.get(start..end)?;
            let lines = raw_lines(part, 1);
            if !part.is_empty() && lines.len() != meetings::parse_transcript(part).len() {
                return None;
            }
            for (ms, raw) in lines {
                let (at, recorded) = names.next()?;
                if at != ms {
                    return None;
                }
                rows.push(JoinedRow {
                    part_id: part_id.clone(),
                    raw,
                    recorded,
                    ms,
                    second: ms / 1000,
                    index: rows.len(),
                });
            }
            start = end;
        }
        if names.next().is_some() || rows.len() != meetings::parse_transcript(&recorded).len() {
            return None;
        }
        Some((recorded, Some(JoinedRows { revision, rows })))
    };
    aligned().unwrap_or_else(|| (session.prepared_text(hex, raw.into()), None))
}

fn proven_folder(dir: &Path) -> bool {
    let st = super::state_dir();
    let Some(id) = part_id(dir, &st) else {
        return true;
    };
    raw_and_recorded((&st, &super::meetings_dir()), dir, Some(id))
        .is_ok_and(|(_, rows)| rows.is_some())
}

fn unique_part_for_raw(table: &JoinedRows, raw: &str) -> bool {
    let mut parts = table
        .rows
        .iter()
        .filter(|r| r.raw == raw)
        .map(|r| r.part_id.as_str());
    let Some(first) = parts.next() else {
        return true;
    };
    parts.all(|p| p == first)
}
pub fn is_joined(m: &Meeting) -> bool {
    part_id(&m.folder, &super::state_dir()).is_some() || displayed_rows(m).is_some()
}
/// True when `raw` appears in more than one part (or cannot be scoped) in a joined meeting.
pub fn is_ambiguous_raw_speaker(m: &Meeting, raw: &str) -> bool {
    if !is_joined(m) {
        return false;
    }
    displayed_rows(m).is_none_or(|table| !unique_part_for_raw(&table, raw))
}

/// Who a speaker edit targets and which transcript revision the caller read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    scope: Option<Scope>,
    pub shown: String,
    pub raw_speaker: Option<String>,
    pub words: Words,
    pub diarization: Option<Diarization>,
}
/// Whether `shown` is a name the user gave, so [`Change::Reset`] would take it back.
pub fn is_given(folder: &Path, shown: &str) -> bool {
    Labels::load(folder).has_given_name(shown)
}
/// Linked `person_id` for a whole speaker (`sec: None`) or a specific line (`sec: Some(s)`).
pub fn person_id(d: &Path, sec: Option<u64>, r: Option<&str>, rec: &str) -> Option<String> {
    if !proven_folder(d) {
        return None;
    }
    linked_person(&Labels::load(d), sec, r, rec)
}
fn linked_person(l: &Labels, sec: Option<u64>, r: Option<&str>, rec: &str) -> Option<String> {
    if l.scoped {
        let table = l.rows.as_ref()?;
        let row = unique_scope_row(
            table
                .rows
                .iter()
                .filter(|row| sec.is_none_or(|s| row.second == s)),
            |row| {
                r.filter(|id| speakers::hex_id(id))
                    .map_or_else(|| row.recorded == rec, |id| row.raw == id)
            },
        )?;
        return l.person_scoped(sec, &row.part_id, &row.speaker_key());
    }
    let ks = [r.filter(|id| speakers::hex_id(id)), Some(rec)];
    let p = |nm: Option<&Fps>, pm: Option<&Fps>| {
        let has = |m: Option<&Fps>, k: &str| m.is_some_and(|x| x.contains_key(k));
        let hit = |k: &&str| has(nm, k) || has(pm, k);
        let k = ks.into_iter().flatten().find(hit)?;
        Some(pm.and_then(|m| m.get(k)).cloned())
    };
    let a = sec.and_then(|s| p(l.lines.get(&s), l.line_people.get(&s)));
    a.or_else(|| p(Some(&l.names), Some(&l.people))).flatten()
}
/// Whole-cluster person links that survived the transcript fingerprint checks.
pub fn bound_speakers(d: &Path) -> Vec<(String, String)> {
    if !proven_folder(d) {
        return Vec::new();
    }
    bound(&Labels::load(d))
}
fn bound(labels: &Labels) -> Vec<(String, String)> {
    if labels.scoped {
        let Some(table) = labels.rows.as_ref() else {
            return Vec::new();
        };
        let mut owners: BTreeMap<&str, std::collections::BTreeSet<ScopeId>> = BTreeMap::new();
        for r in &table.rows {
            let tok = if speakers::hex_id(&r.raw) {
                r.raw.as_str()
            } else {
                r.recorded.as_str()
            };
            owners.entry(tok).or_default().insert(r.scope_id());
        }
        return labels
            .scopes
            .iter()
            .filter_map(|rec| {
                let Entry::Named {
                    person: Some(pid), ..
                } = rec.whole.as_ref()?
                else {
                    return None;
                };
                let tok = rec.speaker.token();
                owners
                    .get(tok)
                    .is_some_and(|s| s.len() == 1)
                    .then(|| (tok.to_owned(), pid.clone()))
            })
            .collect();
    }
    let recorded: std::collections::BTreeSet<_> = labels
        .disk
        .as_ref()
        .into_iter()
        .flat_map(|(_, _, rec, _)| raw_lines(rec, 1000))
        .map(|(_, label)| label)
        .collect();
    labels
        .people
        .iter()
        .filter(|(k, _)| speakers::hex_id(k) || recorded.contains(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
fn multipart_for_write(
    state: &Path,
    id: &str,
    folder: &Path,
    hinted_parts: usize,
) -> io::Result<bool> {
    if hinted_parts > 1 {
        return Ok(true);
    }
    if part_id(folder, state).is_none() {
        return Ok(false);
    }
    Ok(meeting_parts::read(state, id)?.is_some_and(|s| s.parts.len() > 1))
}
/// Runs a joined transcript write while migrating provable legacy names with crash recovery.
pub(crate) fn write_joined<T>(
    (state, hex): Dirs<'_>,
    id: &str,
    folder: &Path,
    part_count: usize,
    target_transcript: &[u8],
    publish: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    if !multipart_for_write(state, id, folder, part_count)? {
        return publish();
    }
    let _lock = lock(state, id)?;
    recover_first_join(folder)?;
    if !folder.join(FILE).try_exists()? {
        return publish();
    }
    let previous = file_reads::read(&folder.join(FILE), 4 * 1024 * 1024)?;
    let current = Labels::read_bytes(&previous)?;
    let expected = expected_meeting_uuid(state, None, id);
    if !current.matches_meeting(expected.as_deref()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "meeting_uuid"));
    }
    if current.is_scoped() {
        return publish();
    }
    let mut next = current;
    next.scoped = true;
    next.schema = SCHEMA_SCOPED;
    match read_pair((state, hex), folder, Some(id), None).ok() {
        Some(((raw, rec), Some(table)))
            if !raw.is_empty() && next.check_legacy_tokens(|| Ok(&raw)).is_ok() =>
        {
            next.migrate_to_scopes(&raw, &rec, &table);
            next.words_fingerprint = Some(Words::of(&rec).hex());
            next.diarization_fingerprint = Some(Diarization::of(&raw).hex());
        }
        _ => {
            next.clear_legacy();
            next.scopes.clear();
        }
    }
    let previous_text = String::from_utf8(previous.clone())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let backup = FirstJoinBackup {
        previous: previous_text,
        target_hash: blake3::hash(target_transcript).to_hex().to_string(),
    };
    store_io::write(&folder.join(FIRST_JOIN_BACKUP), &backup)?;
    if let Err(err) = next.save(folder) {
        let _ = remove_first_join_backup(folder);
        return Err(err);
    }
    let result = publish();
    if result.is_err() {
        let _ = store_io::atomic_write(&folder.join(FILE), &previous);
    }
    let _ = remove_first_join_backup(folder);
    result
}
/// Invalidates legacy flat speaker-label maps before joined transcript text is published.
#[cfg(test)]
pub(crate) fn guard_first_join(
    state: &Path,
    id: &str,
    folder: &Path,
    part_count: usize,
) -> io::Result<()> {
    let current_bytes = file_reads::read(
        &folder.join("english-transcript.md"),
        super::live::ROLLING_MAX_BYTES,
    )
    .unwrap_or_default();
    write_joined(
        (state, &super::meetings_dir()),
        id,
        folder,
        part_count,
        &current_bytes,
        || Ok(()),
    )
}
/// Same guard when the caller already holds [`lock`].
pub(crate) fn guard_first_join_locked(
    _guard: &store_io::LockGuard,
    folder: &Path,
    part_count: usize,
) -> io::Result<()> {
    if part_count <= 1 || !folder.join(FILE).try_exists()? {
        return Ok(());
    }
    let current = Labels::read(folder)?;
    if current.schema >= SCHEMA_SCOPED {
        return Ok(());
    }
    Labels {
        schema: SCHEMA_SCOPED,
        scoped: true,
        meeting_uuid: current.meeting_uuid,
        ..Labels::default()
    }
    .save(folder)
}
/// Held while the names, or the transcript they belong to, are written.
pub(crate) fn lock(state: &Path, id: &str) -> io::Result<store_io::LockGuard> {
    store_io::lock(&state.join(format!("local/speaker-labels/{id}.lock")))
}
/// Identifies a transcript by its times and words, whoever is named as saying them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words(blake3::Hash);
impl Words {
    pub fn of(transcript: &str) -> Self {
        let mut h = blake3::Hasher::new();
        for l in transcript.split_inclusive('\n') {
            let (r, b) = (split_line(l).map_or(0..0, |(_, r)| r), l.as_bytes());
            h.update(&b[..r.start]).update(&b[r.end..]);
        }
        Self(h.finalize())
    }
    pub fn hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}
/// Identifies a transcript's `(second, raw_speaker_id)` assignment in line order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Diarization(blake3::Hash);
impl Diarization {
    pub fn of(raw_transcript: &str) -> Self {
        Self::from_lines(&raw_lines(raw_transcript, 1000))
    }
    fn from_lines(lines: &[SpLine]) -> Self {
        let mut h = blake3::Hasher::new();
        for (s, sp) in lines {
            let (b, n) = (sp.as_bytes(), (sp.len() as u32).to_le_bytes());
            h.update(&s.to_le_bytes()).update(&n).update(b);
        }
        Self(h.finalize())
    }
    pub fn hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}
/// Applies `change` to the speaker shown as `shown` while the transcript still has `words`.
pub fn change(meeting: &Meeting, shown: &str, words: Words, change: Change) -> Result<(), String> {
    let t = Target {
        scope: None,
        shown: shown.into(),
        raw_speaker: None,
        words,
        diarization: None,
    };
    change_target(meeting, &t, change, None)
}
/// Applies `change` to `target` with an optional `person_id`, guarded by `Words` and `Diarization`.
pub fn change_target(m: &Meeting, t: &Target, c: Change, p: Option<&str>) -> Result<(), String> {
    change_target_in((&super::state_dir(), &super::meetings_dir()), (m, t, c, p))
}
fn change_target_in((state, hex): Dirs<'_>, (m, t, c, p): TargetEdit<'_>) -> Result<(), String> {
    const FAILED: &str = "Could not save the speaker name. Try again.";
    const CHANGED: &str = "That line changed. Reopen the meeting and try again.";
    const PEER: &str = "This meeting is from another device, so its speakers can't be named here.";
    const OWN: &str = "Your own lines can be named one at a time.";
    let err = |b: bool, msg: &str| (!b).then_some(()).ok_or_else(|| msg.to_owned());
    err(m.device.is_some(), PEER)?;
    let claim = meeting_delete::claim_write(state, &m.id).ok();
    let _claim = claim.flatten().ok_or(FAILED)?;
    let _lock = lock(state, &m.id).map_err(|_| FAILED)?;
    err(swap_pending(&m.folder), RESTORE_FIRST)?;
    if part_id(&m.folder, state).is_some() {
        recover_first_join(&m.folder).map_err(|_| FAILED)?;
    }
    let ((raw, recorded), current) = raw_and_recorded((state, hex), &m.folder, Some(&m.id))
        .map_err(|_| "Could not read the meeting transcript. Try again.")?;
    let (words, diar) = (Words::of(&recorded), Diarization::of(&raw));
    let stale = words != t.words || t.diarization.map_or(p.is_some(), |w| w != diar);
    err(stale, CHANGED)?;
    if let Some(scope) = &t.scope {
        let index = scope.row.index;
        let expected = current.as_ref().and_then(|rows| rows.scope(&m.id, index));
        err(
            expected.as_ref() != Some(scope)
                || displayed_rows(m).as_deref() != current.as_ref()
                || t.raw_speaker.as_ref()
                    != speakers::hex_id(&scope.row.raw).then_some(&scope.row.raw)
                || (t.raw_speaker.is_none() && p.is_some())
                || m.lines.get(index).is_none_or(|l| l.who != t.shown),
            CHANGED,
        )?;
    } else if t.raw_speaker.is_some() && part_id(&m.folder, state).is_some() {
        return Err(CHANGED.into());
    }
    let mut l = Labels::read(&m.folder).map_err(|e| match e.kind() {
        io::ErrorKind::Unsupported => "Update Sidenote on this device to change speaker names.",
        _ => "Could not read this meeting's speaker names.",
    })?;
    let joined = part_id(&m.folder, state).is_some();
    if !joined && (l.schema >= SCHEMA_SCOPED || !l.scopes.is_empty()) {
        return Err("Update Sidenote on this device to change speaker names.".into());
    }
    l.check_legacy_tokens(|| Ok(&raw)).map_err(
        |_| "This transcript has ambiguous legacy speaker names. No changes were saved.",
    )?;
    let person = p.map(str::trim);
    let uuid = expected_meeting_uuid(state, m.source_device_id.as_deref(), &m.id);
    err(
        !l.matches_meeting(uuid.as_deref()),
        "This meeting's speaker names belong to another meeting.",
    )?;
    let bad_p = !person.is_none_or(valid_person_id) || (person.is_some() && uuid.is_none());
    let norm = match c {
        Change::Everywhere(_) if t.shown == "You" && t.raw_speaker.is_none() => {
            return Err(OWN.into());
        }
        Change::Everywhere(to) => Change::Everywhere(speaker_name(&to)?),
        Change::Lines(s, to) => {
            let t0 = to.trim();
            let to = if (t0 == "You" || t0 == "Them") && person.is_none() {
                t0.to_owned()
            } else {
                speaker_name(t0)?
            };
            Change::Lines(s, to)
        }
        other => other,
    };
    if joined {
        let table = current.as_ref().ok_or_else(|| CHANGED.to_owned())?;
        err(t.scope.is_none() && p.is_some(), CHANGED)?;
        l.scoped = true;
        if l.schema < SCHEMA_SCOPED {
            l.migrate_to_scopes(&raw, &recorded, table);
        } else {
            l.sync_scoped(&raw, &recorded, table);
        }
        err(bad_p, "Could not link this person record.")?;
        l.apply_scoped_edit(table, t, &norm, person, CHANGED)?;
        l.meeting_uuid = uuid.or(l.meeting_uuid);
        (l.words_fingerprint, l.diarization_fingerprint) = (Some(words.hex()), Some(diar.hex()));
        return l.save(&m.folder).map_err(|_| FAILED.into());
    }
    let (diff, clusters) = l.sync(&raw, &recorded);
    let (raw_lines, rec_lines) = (raw_lines(&raw, 1000), raw_lines(&recorded, 1000));
    let (lines, want) = ((&raw_lines[..], &rec_lines[..]), t.raw_speaker.as_deref());
    let bad = want.is_some_and(|id| !speakers::hex_id(id) || !clusters.contains_key(id));
    let miss = bad
        || ((diff || want.is_some() || p.is_some()) && !l.has_shown(lines, &t.shown, want, false));
    err(miss, CHANGED)?;
    err(bad_p, "Could not link this person record.")?;
    let mut nl = |s: &_, to, p| l.name_lines(lines, t, (s, to, p));
    match norm {
        Change::Everywhere(to) => l.rename(lines, t, &to, person),
        Change::Reset => l.reset(lines, t),
        Change::ResetLines(s) => err(!nl(&s, None, None), CHANGED)?,
        Change::Lines(s, to) => err(!nl(&s, Some(&to), person), CHANGED)?,
    }
    l.meeting_uuid = uuid.or(l.meeting_uuid);
    (l.words_fingerprint, l.diarization_fingerprint) = (Some(words.hex()), Some(diar.hex()));
    l.cluster_fingerprints = clusters;
    l.save(&m.folder).map_err(|_| FAILED.into())
}
/// The cleaned speaker name, or why it can't be one (reserved labels and raw `sN` ids).
pub fn speaker_name(raw: &str) -> Result<String, String> {
    speakers::clean_name(&raw.replace(['_', ':'], " "))
        .filter(|n| !speakers::hex_id(n))
        .ok_or_else(|| "Type a name other than You, Them, Speaker or Notes.".to_owned())
}
/// Seconds alone cannot distinguish overlapping clusters. Use the pressed line in the saved view.
pub fn line_target(m: &Meeting, index: usize) -> Option<Target> {
    m.lines.get(index)?;
    SuggestionView::load(m, None)?.target(index)
}

/// A single disk revision, scoped to one suggestion pass.
pub struct SuggestionView<'a> {
    meeting: &'a Meeting,
    labels: Labels,
    table: Option<Arc<JoinedRows>>,
    lines: Vec<SpLine>,
    words: Words,
    diarization: Diarization,
}
impl<'a> SuggestionView<'a> {
    pub fn new(m: &'a Meeting, text: String) -> Option<Self> {
        Self::load(m, Some(text))
    }
    fn load(m: &'a Meeting, text: Option<String>) -> Option<Self> {
        let state = super::state_dir();
        let id = part_id(&m.folder, &state);
        let suggestions = text.is_some();
        let ((raw, recorded), current) =
            read_pair((&state, &super::meetings_dir()), &m.folder, id, text).ok()?;
        let table = if id.is_some() || displayed_rows(m).is_some() {
            let table = displayed_rows(m)?;
            if id != Some(m.id.as_str()) || current.as_ref() != Some(table.as_ref()) {
                return None;
            }
            Some(table)
        } else {
            None
        };
        let words = Words::of(&recorded);
        let lines = raw_lines(&raw, 1000);
        if words != Words::of(&m.transcript_raw) || lines.len() != m.lines.len() {
            return None;
        }
        let diarization = Diarization::from_lines(&lines);
        let expected_uuid =
            id.and_then(|id| expected_meeting_uuid(&state, m.source_device_id.as_deref(), id));
        let labels = if suggestions {
            let table_rows = table.clone();
            Labels::read(&m.folder).unwrap_or_default().with_loaded(
                id.is_some(),
                expected_uuid.as_deref(),
                || Some(((raw, recorded), table_rows)),
            )
        } else {
            Labels::default()
        };
        Some(Self {
            meeting: m,
            labels,
            table,
            lines,
            words,
            diarization,
        })
    }
    pub fn bound(&self) -> Vec<(String, String)> {
        bound(&self.labels)
    }
    pub fn raw_speaker(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(|(_, who)| who.as_str())
    }
    /// Whether `raw` belongs to at most one part in a joined meeting (always true for single-part).
    pub fn raw_speaker_unique(&self, raw: &str) -> bool {
        self.table
            .as_ref()
            .is_none_or(|table| unique_part_for_raw(table, raw))
    }
    pub fn person(&self, second: u64, raw: &str, shown: &str) -> Option<String> {
        linked_person(&self.labels, Some(second), Some(raw), shown)
    }
    pub fn target(&self, index: usize) -> Option<Target> {
        let m = self.meeting;
        let line = m.lines.get(index)?;
        let scope = match &self.table {
            Some(table) => Some(table.scope(&m.id, index)?),
            None => None,
        };
        let lines = &self.lines;
        let (sec, speaker) = lines.get(index)?;
        if let Some(target) = &scope
            && (target.row.second != *sec || target.row.raw != *speaker)
        {
            return None;
        }
        if Some(*sec) != line.seconds || (scope.is_none() && !speakers::hex_id(speaker)) {
            return None;
        }
        Some(Target {
            scope,
            shown: line.who.clone(),
            raw_speaker: speakers::hex_id(speaker).then(|| speaker.clone()),
            words: self.words,
            diarization: Some(self.diarization),
        })
    }
}

pub fn suggestion_disk_stamp(folder: &Path) -> Option<(String, String)> {
    Some((
        super::recording_source::revision::file(&folder.join("english-transcript.md")).ok()?,
        super::recording_source::revision::file(&folder.join(FILE)).ok()?,
    ))
}

fn load_pair(dir: &Path) -> Option<(String, String)> {
    let st = super::state_dir();
    raw_and_recorded((&st, &super::meetings_dir()), dir, part_id(dir, &st))
        .ok()
        .map(|(pair, _)| pair)
}
fn expected_meeting_uuid(state: &Path, source_device: Option<&str>, id: &str) -> Option<String> {
    let dev = source_device
        .is_none()
        .then(|| super::DeviceSettings::read_in(state).ok())
        .flatten();
    let device = source_device.or_else(|| dev.as_ref().map(|d| d.id.as_str()))?;
    meetings_domain::ids::meeting_id(device, id)
        .ok()
        .map(|u| u.to_string())
}
fn part_id<'a>(dir: &'a Path, st: &Path) -> Option<&'a str> {
    let joined = dir.parent() == Some(meeting_parts::inputs(st).as_path());
    joined.then(|| dir.file_name()?.to_str()).flatten()
}
/// The recorded names for `raw`, using each joined part's own speaker table as `Labels::load` does.
pub(crate) fn recorded(dir: &Path, raw: String) -> String {
    let st = super::state_dir();
    let ses = part_id(dir, &st).and_then(|id| meeting_parts::read(&st, id).ok().flatten());
    match ses {
        Some(s) => joined_view(&s, &st, &super::meetings_dir(), &raw).0,
        None => speakers::resolve_recorded(dir, raw),
    }
}
fn raw_and_recorded(
    (st, hex): Dirs<'_>,
    dir: &Path,
    id: Option<&str>,
) -> io::Result<(Strs, Option<JoinedRows>)> {
    read_pair((st, hex), dir, id, None)
}
fn read_pair(
    (st, hex): Dirs<'_>,
    dir: &Path,
    id: Option<&str>,
    text: Option<String>,
) -> io::Result<(Strs, Option<JoinedRows>)> {
    let ses = id.map(|i| meeting_parts::read(st, i)).transpose()?;
    let ses = ses.flatten();
    if let Some(s) = ses.as_ref().filter(|s| s.shows_linked_text()) {
        let t = s.view_text(hex)?;
        return Ok(((t.clone(), t), None));
    }
    let p = dir.join("english-transcript.md");
    let r = match text.map_or_else(|| file_reads::text(&p, super::live::ROLLING_MAX_BYTES), Ok) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        raw => raw?,
    };
    let (rec, rows) = match ses {
        Some(s) => joined_view(&s, st, hex, &r),
        None => (speakers::resolve_recorded(dir, r.clone()), None),
    };
    Ok(((r, rec), rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const RAW: &str = "[00:00:01.000] You (English): Hi\n[00:00:02.500] Them (English): Hello\n[00:00:09.000] Them (English): Bye\nstray Them (English): text\n";

    fn compare(m: &Meeting) {
        let view = file_reads::text(
            &m.folder.join("english-transcript.md"),
            super::super::live::ROLLING_MAX_BYTES,
        )
        .ok()
        .and_then(|text| SuggestionView::new(m, text));
        for (i, line) in m.lines.iter().enumerate() {
            assert_eq!(view.as_ref().and_then(|v| v.target(i)), line_target(m, i));
            if let (Some(v), Some(sec)) = (&view, line.seconds) {
                assert_eq!(
                    v.person(sec, &line.who, &line.who),
                    person_id(&m.folder, Some(sec), Some(&line.who), &line.who)
                );
                assert_eq!(v.bound(), bound_speakers(&m.folder));
            }
        }
    }
    #[test]
    fn refresh_tracks_disk_changes() {
        let f = Fixture::new();
        compare(&f.meeting);
        let path = f.meeting.folder.join("english-transcript.md");
        fs::write(&path, RAW.replace("Hi", "Changed")).unwrap();
        compare(&f.meeting);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        compare(&f.meeting);
    }
    #[test]
    fn turns_reuse_parsed_rows() {
        let raw = RAW.repeat(20);
        let f = Fixture::with_transcript(&raw);
        let view = SuggestionView::new(&f.meeting, raw).unwrap();
        let before = PARSES.get();
        for i in 0..f.meeting.lines.len() {
            let _ = view.person(1, "You", "You");
            let _ = view.target(i);
        }
        assert_eq!(before, PARSES.get());
    }
    struct Fixture {
        root: tempfile::TempDir,
        meeting: Meeting,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_transcript(RAW)
        }

        fn with_transcript(raw: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            fs::write(
                root.path().join("device.json"),
                r#"{"id":"11111111111111111111111111111111","name":"fixture"}"#,
            )
            .unwrap();
            let folder = root.path().join("meetings/100-1");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("manifest.json"), r#"{"status":"complete"}"#).unwrap();
            fs::write(folder.join("english-summary.json"), "{}").unwrap();
            fs::write(folder.join("english-transcript.md"), raw).unwrap();
            let meeting = Meeting::load(&folder).unwrap();
            Self { root, meeting }
        }

        fn change(&mut self, shown: &str, change: Change) -> Result<(), String> {
            let target = Target {
                scope: None,
                shown: shown.to_owned(),
                raw_speaker: None,
                words: Words::of(&self.meeting.transcript_raw),
                diarization: None,
            };
            self.change_target(&target, change, None)
        }

        fn change_target(
            &mut self,
            target: &Target,
            change: Change,
            person_id: Option<&str>,
        ) -> Result<(), String> {
            let hex = self.root.path().join("meetings");
            change_target_in(
                (self.root.path(), &hex),
                (&self.meeting, target, change, person_id),
            )?;
            self.meeting = Meeting::load(&self.meeting.folder).unwrap();
            Ok(())
        }

        fn speakers(&self) -> Vec<&str> {
            self.meeting.lines.iter().map(|l| l.who.as_str()).collect()
        }
    }

    #[test]
    fn a_name_on_a_number_goes_when_another_voice_gets_that_number() {
        let pair = |at: &str| {
            let line = |who: &str| format!("[00:00:{at}.000] {who} (English): Hello\n");
            (line("s1"), line("Speaker_1"))
        };
        let (raw, recorded) = pair("02");
        let mut labels = Labels {
            names: Fps::from([("Speaker 1".into(), "Priya".into())]),
            cluster_fingerprints: cluster_fps(&raw, &recorded),
            ..Labels::default()
        };
        labels.sync(&raw, &recorded);
        assert_eq!(labels.names["Speaker 1"], "Priya");
        let (raw, recorded) = pair("07");
        labels.sync(&raw, &recorded);
        assert!(labels.names.is_empty());
    }
    #[test]
    fn legacy_recorded_override_survives_an_unrelated_edit_and_reload() {
        let raw = "[00:00:01] s1 (English): One\n[00:00:02] s1 (English): Two\n[00:00:03] s2 (English): Three";
        let mut f = Fixture::with_transcript(raw);
        let folder = f.meeting.folder.clone();
        fs::write(
            folder.join("manifest.json"),
            r#"{"status":"complete","speakers":[{"id":"s1","name":"jo_smith","from":"user"}]}"#,
        )
        .unwrap();
        let old = raw.replace(" s1 ", " jo_smith ").replace(" s2 ", " Them ");
        let saved = serde_json::json!({
            "schema": 2, "names": {"jo smith":"Joseph"}, "people":{"jo smith":"person-1"},
            "lines":{"2":{"jo smith":"Joe"}}, "line_people":{"2":{"jo smith":"person-2"}},
            "cluster_fingerprints": cluster_fps(raw, &old),
            "words_fingerprint": Words::of(raw).hex(),
            "diarization_fingerprint": Diarization::of(raw).hex()
        });
        fs::write(folder.join(FILE), saved.to_string()).unwrap();
        f.meeting = Meeting::load(&folder).unwrap();
        assert_eq!(f.speakers(), ["Joseph", "Joe", "Them"]);
        f.change("Them", Change::Everywhere("Mira".into())).unwrap();
        assert_rollback_refuses_rename(&mut f);
        f.meeting = Meeting::load(&folder).unwrap();
        assert_eq!(f.speakers(), ["Joseph", "Joe", "Mira"]);
        let labels = Labels::read(&folder).unwrap();
        assert_eq!(labels.people["jo_smith"], "person-1");
        assert_eq!(labels.line_people[&2]["jo_smith"], "person-2");
        assert_eq!(
            labels.cluster_fingerprints["jo_smith"],
            saved["cluster_fingerprints"]["jo smith"].as_str().unwrap()
        );
        assert!(!labels.names.contains_key("jo smith"));
        let pair = load_pair(&folder).unwrap();
        let bytes = Labels::without_lines(&folder, Some(&pair), |_| true)
            .unwrap()
            .unwrap();
        fs::write(folder.join(FILE), bytes).unwrap();
        assert_rollback_refuses_rename(&mut f);
        let regenerated = Labels::read(&folder).unwrap();
        assert_eq!(regenerated.names, labels.names);
        assert_eq!(regenerated.people, labels.people);
        assert_eq!(
            regenerated.cluster_fingerprints,
            labels.cluster_fingerprints
        );
        assert!(regenerated.lines.is_empty() && regenerated.line_people.is_empty());
    }

    #[test]
    fn marker_only_names_protect_both_writes_from_rollback() {
        let raw = "[00:00:01] ~sn1~~sn1~Alice (English): One\n[00:00:02] Them (English): Two";
        let mut f = Fixture::with_transcript(raw);
        f.change("~sn1~Alice", Change::Everywhere("Asha".into()))
            .unwrap();
        assert_rollback_refuses_rename(&mut f);
        let folder = f.meeting.folder.clone();
        let pair = (raw.to_owned(), raw.to_owned());
        let bytes = Labels::without_lines(&folder, Some(&pair), |_| true)
            .unwrap()
            .unwrap();
        fs::write(folder.join(FILE), bytes).unwrap();
        assert_rollback_refuses_rename(&mut f);
        assert_eq!(Labels::read(&folder).unwrap().names["~sn1~Alice"], "Asha");
    }

    #[test]
    fn ambiguous_legacy_marker_refuses_unrelated_edits_and_regeneration() {
        let raw = "[00:00:01] ~sn1~~sn1~Alice (English): One\n[00:00:02] Them (English): Two";
        let mut f = Fixture::with_transcript(raw);
        let saved = serde_json::json!({
            "schema": 2, "names": {"~sn1~~sn1~Alice":"Asha"},
            "people":{"~sn1~~sn1~Alice":"person-1"},
            "line_people":{"1":{"~sn1~~sn1~Alice":"person-2"}}
        });
        fs::write(f.meeting.folder.join(FILE), saved.to_string()).unwrap();
        assert_labels_unchanged(&mut f, |f| {
            let err = f
                .change("Them", Change::Everywhere("Mira".into()))
                .unwrap_err();
            assert!(err.contains("ambiguous legacy"));
            assert_eq!(
                Labels::without_lines(&f.meeting.folder, None, |_| true)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        });
    }

    #[test]
    fn regenerating_a_direct_name_keeps_its_override_and_person_link() {
        let old = "[00:00:01.000] jo_smith (English): Hi\n";
        let f = Fixture::with_transcript(old);
        let folder = &f.meeting.folder;
        let saved = serde_json::json!({
            "schema": 2, "names": {"jo smith":"Joseph"}, "people":{"jo smith":"person-1"},
            "cluster_fingerprints": cluster_fps(old, old),
            "words_fingerprint": Words::of(old).hex(),
            "diarization_fingerprint": Diarization::of(old).hex()
        });
        fs::write(folder.join(FILE), saved.to_string()).unwrap();
        let next = crate::core::notes::render_joined_transcript(
            r#"{"start_ms":1000,"speaker":"jo_smith","text":"Hi"}"#,
        );
        let expected = cluster_fps(&next, &next);
        assert_ne!(expected["jo_smith"], cluster_fps(old, old)["jo smith"]);
        let mut synced = Labels::read(folder).unwrap();
        synced.sync(&next, &next);
        let bytes = Labels::without_lines(folder, Some(&(next.clone(), next.clone())), |_| true)
            .unwrap()
            .unwrap();
        let regenerated: Labels = serde_json::from_slice(&bytes).unwrap();
        for labels in [synced, regenerated] {
            assert_eq!(labels.names["jo_smith"], "Joseph");
            assert_eq!(labels.people["jo_smith"], "person-1");
            assert_eq!(labels.cluster_fingerprints, expected);
        }
        let changed = next.replace("00:00:01", "00:00:02");
        let mut changed_labels = Labels::read(folder).unwrap();
        changed_labels.sync(&changed, &changed);
        assert!(!changed_labels.people.contains_key("jo_smith"));
    }

    #[test]
    fn recorded_key_migration_rejects_changed_clusters_and_ambiguous_names() {
        let mut labels = Labels::default();
        labels.names.insert("a b c".into(), "Joseph".into());
        let mut live = Fps::from([
            ("a_b c".into(), "new".into()),
            ("a b_c".into(), "other".into()),
        ]);
        labels.migrate_recorded_keys(&live, "", "");
        assert_eq!(labels.names["a b c"], "Joseph");
        live.remove("a b_c");
        labels
            .cluster_fingerprints
            .insert("a b c".into(), "old".into());
        labels.migrate_recorded_keys(&live, "", "");
        assert_eq!(labels.names["a b c"], "Joseph");
        labels.cluster_fingerprints.clear();
        labels.migrate_recorded_keys(&live, "", "");
        assert_eq!(labels.names["a_b c"], "Joseph");
    }

    #[test]
    fn applying_another_override_preserves_recorded_underscores() {
        let mut labels = Labels::default();
        labels.names.insert("s2".into(), "Sam Lee".into());
        let raw = "[00:00:01] s1 (English): One\n[00:00:02] s2 (English): Two";
        let resolved = raw.replace(
            " s1 ",
            &format!(" {} ", speakers::timed_label("jo_smith Jr")),
        );
        let rendered = labels.render_with_raw(raw, resolved);
        let lines = crate::core::parse_transcript(&rendered);
        assert_eq!(lines[0].who, "jo_smith Jr");
        assert_eq!(lines[1].who, "Sam Lee");
    }

    #[test]
    fn a_name_with_separators_reads_back_and_resets() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Mary_Jane: Sales".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Mary Jane Sales", "Mary Jane Sales"]);
        assert!(is_given(&f.meeting.folder, "Mary Jane Sales"));
        f.change("Mary Jane Sales", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(
            f.change("Them", Change::Everywhere("_You_".into()))
                .is_err()
        );
    }

    #[test]
    fn resetting_one_line_does_not_show_the_name_used_elsewhere() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        f.change("Asha", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Asha"]);
        f.change("Ravi", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Asha"]);
        f.change("Asha", Change::ResetLines(9..=9)).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(f.change("Asha", Change::ResetLines(9..=9)).is_err());
        f.change("Them", Change::Lines(2..=2, "Asha".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Them"]);
    }

    #[test]
    fn a_rename_reaches_every_line_and_leaves_the_recording_alone() {
        let mut f = Fixture::new();
        let manifest = fs::read(f.meeting.folder.join("manifest.json")).unwrap();
        f.change("Them", Change::Everywhere("Asha  Rao".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha Rao", "Asha Rao"]);
        assert_eq!(
            fs::read_to_string(f.meeting.folder.join("english-transcript.md")).unwrap(),
            RAW
        );
        assert_eq!(
            fs::read(f.meeting.folder.join("manifest.json")).unwrap(),
            manifest
        );
        f.change("Asha Rao", Change::Everywhere("Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Ravi"]);
        assert!(is_given(&f.meeting.folder, "Ravi"));
        f.change("Ravi", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Them"]);
        assert!(!is_given(&f.meeting.folder, "Them"));
    }

    #[test]
    fn one_line_can_be_named_merged_and_put_back() {
        let mut f = Fixture::new();
        f.change("Them", Change::Lines(9..=9, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Them", "Ravi"]);
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Ravi"]);
        f.change("Ravi", Change::Everywhere("Asha".into())).unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Asha"]);
        f.change("Asha", Change::Lines(9..=9, "Them".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Asha", "Them"]);
        f.change("You", Change::Lines(1..=1, "Meera".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["Meera", "Asha", "Them"]);
    }

    #[test]
    fn refused_names_change_nothing() {
        let mut f = Fixture::new();
        for name in ["", "  ", "Them", "notes", "s2"] {
            assert!(f.change("Them", Change::Everywhere(name.into())).is_err());
        }
        assert!(f.change("You", Change::Everywhere("Asha".into())).is_err());
        assert!(
            f.change("Them", Change::Lines(5..=6, "Asha".into()))
                .is_err()
        );
        assert!(!f.meeting.folder.join(FILE).exists());
        f.meeting.device = Some("other".into());
        assert!(f.change("Them", Change::Everywhere("Asha".into())).is_err());
        let target = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: None,
            words: Words::of(&f.meeting.transcript_raw),
            diarization: Some(Diarization::of(RAW)),
        };
        assert!(
            f.change_target(
                &target,
                Change::Everywhere("Asha".into()),
                Some("person-asha")
            )
            .is_err()
        );
        assert!(!f.meeting.folder.join(FILE).exists());
    }

    fn assert_labels_unchanged(f: &mut Fixture, edit: impl FnOnce(&mut Fixture)) {
        let labels = fs::read(f.meeting.folder.join(FILE)).unwrap();
        edit(f);
        assert_eq!(fs::read(f.meeting.folder.join(FILE)).unwrap(), labels);
    }

    fn assert_rollback_refuses_rename(f: &mut Fixture) {
        assert_labels_unchanged(f, |f| {
            let folder = &f.meeting.folder;
            let rename = Labels::read_supported(folder, 2).and_then(|mut labels| {
                labels.names.insert("Them".into(), "Other".into());
                labels.schema = 2;
                store_io::write(&folder.join(FILE), &labels)
            });
            assert_eq!(rename.unwrap_err().kind(), io::ErrorKind::Unsupported);
        });
    }

    #[test]
    fn a_name_is_refused_after_the_transcript_is_swapped() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        let transcript = f.meeting.folder.join("english-transcript.md");
        assert_labels_unchanged(&mut f, |f| {
            fs::write(&transcript, RAW.replace("Hello", "Namaste")).unwrap();
            for change in [
                Change::Lines(2..=2, "Ravi".into()),
                Change::Everywhere("Ravi".into()),
                Change::ResetLines(2..=2),
                Change::Reset,
            ] {
                let refused = f.change("Asha", change).unwrap_err();
                assert!(refused.starts_with("That line changed"));
            }
        });
        fs::write(&transcript, RAW).unwrap();
        f.change("Asha", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        assert_eq!(f.speakers(), ["You", "Ravi", "Asha"]);
    }

    #[test]
    fn prompts_read_the_given_names() {
        let mut f = Fixture::new();
        f.change("Them", Change::Everywhere("Asha Rao".into()))
            .unwrap();
        let prompt = speakers::resolve_saved_transcript(&f.meeting.folder, RAW.into());
        assert!(prompt.contains("] Asha_Rao (English): Hello"));
        assert!(prompt.contains("stray Them (English): text"));
    }

    #[test]
    fn routed_lines_take_the_same_names() {
        use crate::core::meeting_router::{english_fallback, jobs};
        let baseline = jobs::read_baseline(
            br#"{"source":"system","start_ms":2500,"end_ms":3000,"text":"Hello"}
{"source":"system","start_ms":9000,"end_ms":9500,"text":"Bye"}"#,
        )
        .unwrap();
        let mut routed =
            english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        let mut labels = Labels::default();
        let ls = [(2, "Them".into()), (9, "Ana Lee".into())];
        let tgt = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: None,
            words: Words::of(""),
            diarization: None,
        };
        labels.rename((&ls, &ls), &tgt("Them"), "Asha", None);
        labels
            .lines
            .insert(9, BTreeMap::from([("Them".into(), "Ravi".into())]));
        labels.apply_routed(&mut routed);
        let who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
        assert_eq!(who, ["Asha", "Ravi"]);

        routed.segments[0].sources[0].chunk.speaker = Some("Ana_Lee".into());
        labels.rename((&ls, &ls), &tgt("Ana Lee"), "Meera", None);
        labels.apply_routed(&mut routed);
        assert_eq!(routed.original_lines()[0].who, "Meera");

        routed.segments[0].sources[0].chunk.speaker = Some("Ana_Lee".into());
        routed.baseline[0].speaker = Some("s1".into());
        labels.apply_routed(&mut routed);
        assert_eq!(routed.original_lines()[0].who, "Ana_Lee");

        routed.baseline[0].speaker = None;
        labels.names.insert("Ana_Lee".into(), "Jo".into());
        labels.apply_routed(&mut routed);
        assert_eq!(routed.original_lines()[0].who, "Jo");
    }

    #[test]
    fn a_recorded_name_with_a_colon_is_read_whole() {
        let label = |line: &'static str| split_line(line).map(|(_, label)| &line[label]);
        assert_eq!(label("[00:00:01] Ana:_PM (English): Hi"), Some("Ana:_PM"));
        assert_eq!(label("[00:00:01] Them: Hi (again)"), Some("Them"));
        assert_eq!(label("[00:00:01] Them: (laughs)"), Some("Them"));
        assert_eq!(label("[00:00:01] Them (English): Hi"), Some("Them"));
    }

    #[test]
    fn schema_1_files_read_without_loss() {
        let f = Fixture::new();
        fs::write(
            f.meeting.folder.join(FILE),
            r#"{"schema":1,"names":{"Them":"Asha"},"lines":{"2":{"Them":"Ravi"}}}"#,
        )
        .unwrap();
        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["You", "Ravi", "Asha"]);
    }

    #[test]
    fn bound_speakers_and_manifest_source_read_bindings_without_a_speaker_roster() {
        use crate::core::recognition::{ParticipantSignalSource, SignalContext, SignalKind};
        let raw = "[00:00:02.000] s2 (English): Two\n[00:00:02.500] s3 (English): Three\n";
        let mut f = Fixture::with_transcript(raw);
        let t_s2 = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &t_s2,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let bound = bound_speakers(&f.meeting.folder);
        assert_eq!(bound, [("s2".to_owned(), "person-priya".to_owned())]);

        let graph = crate::core::graph::GraphSnapshot::default();
        let (aff, domains, orgs) = (
            Default::default(),
            BTreeMap::new(),
            crate::core::orgs::OrgsSnapshot::default(),
        );
        let ctx = SignalContext {
            graph: &graph,
            affiliations: &aff,
            org_domains: &domains,
            orgs: &orgs,
        };
        let signals =
            crate::core::recognition::sources::HexManifestSignalSource.extract(&f.meeting, &ctx);
        assert!(
            signals
                .iter()
                .any(|s| s.kind == SignalKind::ExplicitSpeakerBinding
                    && s.target_speaker.as_deref() == Some("s2")
                    && s.candidate_person_id.as_deref() == Some("person-priya"))
        );
    }

    #[test]
    fn manifest_source_targets_live_recorded_labels() {
        use crate::core::recognition::{ParticipantSignalSource, SignalContext, SignalKind};
        let raw = "[00:00:02.000] Ana (English): Two\n";
        let mut f = Fixture::with_transcript(raw);
        let target = Target {
            scope: None,
            shown: "Ana".into(),
            raw_speaker: None,
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &target,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let mut labels = Labels::load(&f.meeting.folder);
        labels.people.insert("Gone".into(), "person-gone".into());
        labels.save(&f.meeting.folder).unwrap();
        let bound = bound_speakers(&f.meeting.folder);
        assert_eq!(bound, [("Ana".to_owned(), "person-priya".to_owned())]);

        let graph = crate::core::graph::GraphSnapshot::default();
        let (aff, domains, orgs) = (
            Default::default(),
            BTreeMap::new(),
            crate::core::orgs::OrgsSnapshot::default(),
        );
        let ctx = SignalContext {
            graph: &graph,
            affiliations: &aff,
            org_domains: &domains,
            orgs: &orgs,
        };
        let signals =
            crate::core::recognition::sources::HexManifestSignalSource.extract(&f.meeting, &ctx);
        assert!(
            signals
                .iter()
                .any(|s| s.kind == SignalKind::ExplicitSpeakerBinding
                    && s.target_speaker.as_deref() == Some("Ana")
                    && s.candidate_person_id.as_deref() == Some("person-priya"))
        );
    }

    #[test]
    fn older_app_deserializes_schema_2_without_losing_names_or_aliasing_s3() {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct LegacyLabels {
            schema: u32,
            names: BTreeMap<String, String>,
            lines: BTreeMap<u64, BTreeMap<String, String>>,
        }

        let raw = "[00:00:02.000] s2 (English): Two\n[00:00:02.500] s3 (English): Three\n";
        let mut f = Fixture::with_transcript(raw);
        let t_s2 = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &t_s2,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let bytes = fs::read(f.meeting.folder.join(FILE)).unwrap();
        let legacy: LegacyLabels = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(legacy.schema, 2);
        assert_eq!(legacy.names.get("s2").map(String::as_str), Some("Priya"));
        assert!(!legacy.names.contains_key("Them"));
        assert!(legacy.lines.is_empty());

        let mut plain = Fixture::new();
        let t_them = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: None,
            words: Words::of(RAW),
            diarization: Some(Diarization::of(RAW)),
        };
        plain
            .change_target(
                &t_them,
                Change::Everywhere("Asha".into()),
                Some("person-asha"),
            )
            .unwrap();
        let bytes = fs::read(plain.meeting.folder.join(FILE)).unwrap();
        let legacy: LegacyLabels = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(legacy.schema, 2);
        assert_eq!(legacy.names.get("Them").map(String::as_str), Some("Asha"));
    }

    #[test]
    fn naming_s2_cluster_never_renames_s3_even_in_the_same_second() {
        use crate::core::meeting_router::{english_fallback, jobs};

        let raw = "[00:00:02.000] s2 (English): Hi from two\n\
                   [00:00:02.000] s3 (English): Hi from three\n\
                   [00:00:05.000] s2 (English): Again two\n\
                   [00:00:05.500] s3 (English): Again three\n";
        let mut f = Fixture::with_transcript(raw);
        assert_eq!(raw_lines(raw, 1000)[0], (2, "s2".into()));
        assert_eq!(raw_lines(raw, 1000)[1], (2, "s3".into()));
        let t_s2 = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &t_s2,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        assert_eq!(f.speakers(), ["Priya", "Them", "Priya", "Them"]);
        assert_eq!(
            person_id(&f.meeting.folder, None, Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(person_id(&f.meeting.folder, None, Some("s3"), "Them"), None);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s3"), "Them"),
            None
        );

        let prompt = speakers::resolve_saved_transcript(&f.meeting.folder, raw.into());
        assert!(prompt.contains("[00:00:02.000] Priya (English): Hi from two"));
        assert!(prompt.contains("[00:00:02.000] Them (English): Hi from three"));

        let baseline = jobs::read_baseline(
            br#"{"source":"system","start_ms":2000,"end_ms":2200,"text":"Two","speaker":"s2"}
{"source":"system","start_ms":2400,"end_ms":2800,"text":"Three","speaker":"s3"}"#,
        )
        .unwrap();
        let mut routed =
            english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        routed.resolve_original_speakers(&speakers::SpeakerNames::default());
        Labels::load(&f.meeting.folder).apply_routed(&mut routed);
        let routed_who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
        assert_eq!(routed_who, ["Priya", "Them"]);

        let t_priya = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&t_priya, Change::ResetLines(2..=2), None)
            .unwrap();
        assert_eq!(f.speakers(), ["Them", "Them", "Priya", "Them"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(5), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );

        let mut f2 = Fixture::with_transcript(raw);
        f2.change_target(
            &t_s2,
            Change::Lines(2..=2, "Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        assert_eq!(f2.speakers(), ["Priya", "Them", "Them", "Them"]);
        assert_eq!(
            person_id(&f2.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            person_id(&f2.meeting.folder, Some(2), Some("s3"), "Them"),
            None
        );
    }

    #[test]
    fn person_pick_is_scoped_to_cluster_even_with_identical_starts() {
        let raw = "[00:00:02.000] s2 (English): Two\n[00:00:02.000] s3 (English): Three\n";
        for change in [
            Change::Everywhere("Priya".into()),
            Change::Lines(2..=2, "Priya".into()),
        ] {
            let mut f = Fixture::with_transcript(raw);
            let target = line_target(&f.meeting, 0).unwrap();
            assert_eq!(target.raw_speaker.as_deref(), Some("s2"));
            f.change_target(&target, change, Some("priya")).unwrap();
            assert_eq!(f.speakers(), ["Priya", "Them"]);
            assert_eq!(
                person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
                Some("priya")
            );
            assert_eq!(
                person_id(&f.meeting.folder, Some(2), Some("s3"), "Them"),
                None
            );
        }
    }

    #[test]
    fn swapped_clusters_with_identical_words_drop_affected_links() {
        let before = "[00:00:02.000] s1 (English): Hello\n\
                      [00:00:05.000] s2 (English): World\n\
                      [00:00:09.000] s3 (English): Bye\n";
        let swapped = "[00:00:02.000] s2 (English): Hello\n\
                       [00:00:05.000] s1 (English): World\n\
                       [00:00:09.000] s3 (English): Bye\n";
        assert_eq!(Words::of(before), Words::of(swapped));
        assert_ne!(Diarization::of(before), Diarization::of(swapped));

        let mut f = Fixture::with_transcript(before);
        for (id, name, person) in [
            ("s1", "Priya", "person-priya"),
            ("s2", "Ravi", "person-ravi"),
            ("s3", "Meera", "person-meera"),
        ] {
            let target = Target {
                scope: None,
                shown: "Them".into(),
                raw_speaker: Some(id.into()),
                words: Words::of(before),
                diarization: Some(Diarization::of(before)),
            };
            f.change_target(&target, Change::Everywhere(name.into()), Some(person))
                .unwrap();
        }
        assert_eq!(f.speakers(), ["Priya", "Ravi", "Meera"]);

        fs::write(f.meeting.folder.join("english-transcript.md"), swapped).unwrap();
        let stale_edit = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: Some("s1".into()),
            words: Words::of(before),
            diarization: Some(Diarization::of(before)),
        };
        assert!(
            f.change_target(&stale_edit, Change::Everywhere("Other".into()), None)
                .unwrap_err()
                .starts_with("That line changed")
        );

        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Them", "Meera"]);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s1"), "Them"), None);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s2"), "Them"), None);
        assert_eq!(
            person_id(&f.meeting.folder, None, Some("s3"), "Them").as_deref(),
            Some("person-meera")
        );

        let kept = Labels::without_lines(
            &f.meeting.folder,
            Some(&(swapped.into(), swapped.into())),
            |_| true,
        )
        .unwrap()
        .unwrap();
        let parsed: Labels = serde_json::from_slice(&kept).unwrap();
        assert_eq!(parsed.people.get("s1"), None);
        assert_eq!(parsed.people.get("s2"), None);
        assert_eq!(
            parsed.people.get("s3").map(String::as_str),
            Some("person-meera")
        );

        let same_clusters = "[00:00:02.000] s1 (English): Namaste\n\
                             [00:00:05.000] s2 (English): Duniya\n\
                             [00:00:09.000] s3 (English): Alvida\n";
        let kept_same = Labels::without_lines(
            &f.meeting.folder,
            Some(&(same_clusters.into(), same_clusters.into())),
            |_| true,
        )
        .unwrap()
        .unwrap();
        let parsed_same: Labels = serde_json::from_slice(&kept_same).unwrap();
        assert_eq!(
            parsed_same.people.get("s1").map(String::as_str),
            Some("person-priya")
        );
        assert_eq!(
            parsed_same.people.get("s2").map(String::as_str),
            Some("person-ravi")
        );
        assert_eq!(
            parsed_same.people.get("s3").map(String::as_str),
            Some("person-meera")
        );
    }

    #[test]
    fn same_second_cluster_swap_drops_both_links_and_future_schema_refuses_writes() {
        let before = "[00:00:02.000] s2 (English): First\n[00:00:02.500] s3 (English): Second\n";
        let swapped = "[00:00:02.000] s3 (English): First\n[00:00:02.500] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(before);
        for (id, name, person) in [
            ("s2", "Priya", "person-priya"),
            ("s3", "Ravi", "person-ravi"),
        ] {
            let target = Target {
                scope: None,
                shown: "Them".into(),
                raw_speaker: Some(id.into()),
                words: Words::of(before),
                diarization: Some(Diarization::of(before)),
            };
            f.change_target(&target, Change::Everywhere(name.into()), Some(person))
                .unwrap();
        }
        fs::write(f.meeting.folder.join("english-transcript.md"), swapped).unwrap();
        let meeting = Meeting::load(&f.meeting.folder).unwrap();
        let who: Vec<_> = meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Them"]);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s2"), "Them"), None);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s3"), "Them"), None);

        let future = r#"{"schema":99,"names":{"Them":"Future"}}"#;
        fs::write(f.meeting.folder.join(FILE), future).unwrap();
        assert!(f.change("Future", Change::Reset).is_err());
        assert_eq!(
            fs::read_to_string(f.meeting.folder.join(FILE)).unwrap(),
            future
        );
    }

    #[test]
    fn joined_transcript_render_keeps_labels_when_part_one_on_disk_differs() {
        let part1 = "[00:00:02.000] Them (English): First\n";
        let joined =
            "[00:00:02.000] Them (English): First\n[00:01:05.000] Them (English): Second\n";
        let f = Fixture::with_transcript(part1);
        let saved = serde_json::json!({
            "schema": 2,
            "names": { "Them": "Priya" },
            "lines": {},
            "words_fingerprint": Words::of(joined).hex(),
            "diarization_fingerprint": Diarization::of(joined).hex(),
            "cluster_fingerprints": cluster_fps(joined, joined),
            "people": { "Them": "person-priya" }
        });
        fs::write(
            f.meeting.folder.join(FILE),
            serde_json::to_string_pretty(&saved).unwrap(),
        )
        .unwrap();
        let rendered = Labels::load(&f.meeting.folder).render(joined.to_owned());
        assert_eq!(
            rendered,
            "[00:00:02.000] Priya (English): First\n[00:01:05.000] Priya (English): Second\n"
        );
    }

    #[test]
    fn legacy_reset_lines_clears_line_only_cluster_override() {
        let raw = "[00:00:05.000] s2 (English): First\n[00:00:05.500] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let target = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &target,
            Change::Lines(5..=5, "Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change("Priya", Change::ResetLines(5..=5)).unwrap();
        let who: Vec<_> = Meeting::load(&f.meeting.folder)
            .unwrap()
            .lines
            .iter()
            .map(|l| l.who.as_str().to_owned())
            .collect();
        assert_eq!(who, ["Them", "Them"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(5), Some("s2"), "Them"),
            None
        );
    }

    #[test]
    fn unlinked_cluster_name_shadows_recorded_label_person_link() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:05.000] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let them = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: None,
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &them,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let s2 = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&s2, Change::Everywhere("Ravi".into()), None)
            .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Ravi", "Priya"]);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s2"), "Them"), None);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, None, Some("s3"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(5), Some("s3"), "Them").as_deref(),
            Some("person-priya")
        );
    }

    #[test]
    fn reset_overridden_line_restores_manifest_recorded_cluster_name() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        fs::write(
            f.meeting.folder.join("manifest.json"),
            r#"{"status":"complete","speakers":[{"id":"s2","name":"Ana","from":"calendar"}]}"#,
        )
        .unwrap();
        f.meeting = Meeting::load(&f.meeting.folder).unwrap();
        let s2 = Target {
            scope: None,
            shown: "Ana".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(&f.meeting.transcript_raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&s2, Change::Everywhere("Priya".into()), None)
            .unwrap();
        f.change("Priya", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        f.change("Ravi", Change::Reset).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Ana", "Priya"]);
    }

    #[test]
    fn reset_cluster_line_override_keeps_recorded_label_above_them_name() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let them = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: None,
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &them,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let s2 = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2,
            Change::Lines(2..=2, "Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        f.change("Ravi", Change::Reset).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Priya"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
    }

    #[test]
    fn person_id_and_routed_reconcile_when_both_words_and_clusters_change() {
        let before = "[00:00:02.000] s1 (English): Hello\n[00:00:05.000] s2 (English): World\n";
        let changed =
            "[00:00:02.000] s2 (English): Different\n[00:00:05.000] s1 (English): Words\n";
        let mut f = Fixture::with_transcript(before);
        for (id, name, person) in [
            ("s1", "Priya", "person-priya"),
            ("s2", "Ravi", "person-ravi"),
        ] {
            let t = Target {
                scope: None,
                shown: "Them".into(),
                raw_speaker: Some(id.into()),
                words: Words::of(before),
                diarization: Some(Diarization::of(before)),
            };
            f.change_target(&t, Change::Everywhere(name.into()), Some(person))
                .unwrap();
        }
        fs::write(f.meeting.folder.join("english-transcript.md"), changed).unwrap();
        assert_eq!(person_id(&f.meeting.folder, None, Some("s1"), "Them"), None);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s2"), "Them"), None);
        let baseline = super::super::meeting_router::jobs::read_baseline(
            br#"{"source":"system","start_ms":2000,"end_ms":2500,"text":"Different","speaker":"s2"}
{"source":"system","start_ms":5000,"end_ms":5500,"text":"Words","speaker":"s1"}"#,
        )
        .unwrap();
        let mut routed = super::super::meeting_router::english_fallback(
            &baseline,
            &Default::default(),
            "fixture".into(),
            "fixture",
        );
        routed.resolve_original_speakers(&speakers::SpeakerNames::default());
        Labels::load(&f.meeting.folder).apply_routed(&mut routed);
        let routed_who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
        assert_eq!(routed_who, ["Them", "Them"]);
    }

    #[test]
    fn resetting_cluster_line_override_preserves_whole_cluster_person_link() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let s2_init = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2_init,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let s2_priya = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2_priya,
            Change::Lines(2..=2, "Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        let s2_ravi = Target {
            scope: None,
            shown: "Ravi".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&s2_ravi, Change::Reset, None).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Priya"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            person_id(&f.meeting.folder, None, Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
    }

    #[test]
    fn prepared_joined_transcript_keeps_per_part_recorded_label_links_on_render() {
        let raw = "[00:00:02.000] s1 (English): First\n[00:01:05.000] s1 (English): Second\n";
        let prepared =
            "[00:00:02.000] Ana (English): First\n[00:01:05.000] Ben (English): Second\n";
        let f = Fixture::with_transcript(raw);
        let saved = serde_json::json!({
            "schema": 2,
            "names": { "Ana": "Ana Silva", "Ben": "Ben Lin" },
            "lines": {},
            "words_fingerprint": Words::of(raw).hex(),
            "diarization_fingerprint": Diarization::of(raw).hex(),
            "cluster_fingerprints": cluster_fps(raw, prepared),
            "people": { "Ana": "person-ana", "Ben": "person-ben" }
        });
        fs::write(
            f.meeting.folder.join(FILE),
            serde_json::to_string_pretty(&saved).unwrap(),
        )
        .unwrap();
        let rendered = Labels::load(&f.meeting.folder).render(prepared.to_owned());
        assert_eq!(
            rendered,
            "[00:00:02.000] Ana_Silva (English): First\n[00:01:05.000] Ben_Lin (English): Second\n"
        );
        let kept = Labels::without_lines(
            &f.meeting.folder,
            Some(&(raw.into(), prepared.into())),
            |_| true,
        )
        .unwrap()
        .unwrap();
        let parsed: Labels = serde_json::from_slice(&kept).unwrap();
        assert_eq!(
            parsed.people.get("Ana").map(String::as_str),
            Some("person-ana")
        );
        assert_eq!(
            parsed.people.get("Ben").map(String::as_str),
            Some("person-ben")
        );
    }

    #[test]
    fn renaming_line_override_with_cluster_target_preserves_whole_cluster_name() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2("Them"),
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change_target(
            &s2("Priya"),
            Change::Lines(2..=2, "Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        f.change_target(
            &s2("Ravi"),
            Change::Everywhere("Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Meera", "Priya"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-meera")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
    }

    #[test]
    fn renaming_recorded_speaker_also_updates_recorded_lines_when_override_matches() {
        let raw = "[00:00:02.000] Ana (English): First\n[00:00:09.000] Ben (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        f.change("Ben", Change::Lines(9..=9, "Ana".into())).unwrap();
        f.change("Ana", Change::Everywhere("Ana Silva".into()))
            .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Ana Silva", "Ana Silva"]);
    }

    #[test]
    fn resetting_cluster_name_above_fallback_them_name_preserves_recorded_label() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let words = Words::of(raw);
        let diar = Some(Diarization::of(raw));
        let whole_them = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: None,
            words,
            diarization: diar,
        };
        f.change_target(
            &whole_them,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words,
            diarization: diar,
        };
        f.change_target(
            &s2("Priya"),
            Change::Everywhere("Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        f.change_target(&s2("Ravi"), Change::Reset, None).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Priya"]);
        assert_eq!(person_id(&f.meeting.folder, None, Some("s2"), "Them"), None);
        assert_eq!(
            person_id(&f.meeting.folder, None, Some("s3"), "Them").as_deref(),
            Some("person-priya")
        );
        let reset_priya = Target {
            scope: None,
            shown: "Priya".into(),
            raw_speaker: None,
            words,
            diarization: diar,
        };
        f.change_target(&reset_priya, Change::Reset, None).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Them"]);
        assert!(Labels::load(&f.meeting.folder).is_empty());
    }

    #[test]
    fn renaming_recorded_label_line_override_with_cluster_target_only_updates_that_line() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:02.500] s3 (English): SameSec\n[00:00:09.000] s2 (English): Later\n";
        let mut f = Fixture::with_transcript(raw);
        f.change("Them", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2("Ravi"),
            Change::Everywhere("Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Meera", "Ravi", "Them"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-meera")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s3"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them"),
            None
        );
    }

    #[test]
    fn resetting_recorded_label_line_override_with_cluster_target_isolates_cluster() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:02.500] s3 (English): SameSec\n[00:00:09.000] s2 (English): Later\n";
        let mut f = Fixture::with_transcript(raw);
        f.change("Them", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&s2("Ravi"), Change::Reset, None).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Ravi", "Them"]);
    }

    #[test]
    fn resetting_cluster_line_above_fallback_line_override_restores_recorded_label() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:02.500] s3 (English): SameSec\n";
        let mut f = Fixture::with_transcript(raw);
        f.change("Them", Change::Lines(2..=2, "Ravi".into()))
            .unwrap();
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2("Ravi"),
            Change::Everywhere("Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        f.change_target(&s2("Meera"), Change::Reset, None).unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Ravi"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them"),
            None
        );

        f.change_target(
            &s2("Them"),
            Change::Lines(2..=2, "Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        f.change_target(&s2("Meera"), Change::ResetLines(2..=2), None)
            .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Them", "Ravi"]);
    }

    #[test]
    fn whole_speaker_rename_and_reset_update_person_only_line_overrides() {
        let raw = "[00:00:02.000] Ana (English): First\n[00:00:09.000] Ana (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let ana = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: None,
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &ana("Ana"),
            Change::Lines(2..=2, "Ana".into()),
            Some("person-old"),
        )
        .unwrap();
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), None, "Ana").as_deref(),
            Some("person-old")
        );
        f.change_target(
            &ana("Ana"),
            Change::Everywhere("Ana Silva".into()),
            Some("person-new"),
        )
        .unwrap();
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), None, "Ana").as_deref(),
            Some("person-new")
        );
        f.change_target(&ana("Ana Silva"), Change::Reset, None)
            .unwrap();
        assert_eq!(person_id(&f.meeting.folder, Some(2), None, "Ana"), None);
        assert!(Labels::load(&f.meeting.folder).is_empty());
    }

    #[test]
    fn same_name_identity_update_on_line_override_preserves_whole_cluster_name() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let s2 = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &s2("Them"),
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change_target(
            &s2("Priya"),
            Change::Lines(2..=2, "Ravi".into()),
            Some("person-ravi-1"),
        )
        .unwrap();
        f.change_target(
            &s2("Ravi"),
            Change::Everywhere("Ravi".into()),
            Some("person-ravi-2"),
        )
        .unwrap();
        let who: Vec<_> = f.meeting.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Ravi", "Priya"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-ravi-2")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
    }

    #[test]
    fn translated_and_routed_prompt_render_preserves_cluster_names() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:05.000] s2 (English): More\n[00:00:09.000] s3 (English): Reply\n";
        let mut f = Fixture::with_transcript(raw);
        let mk = |id: &str| Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some(id.into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &mk("s2"),
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change_target(
            &mk("s3"),
            Change::Everywhere("Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        let translated = "[00:00:02.000] Them (Hindi, translated): First\n[00:00:09.000] Them (Hindi, translated): Reply\n";
        let rendered = Labels::load(&f.meeting.folder).render(translated.to_owned());
        assert_eq!(
            rendered,
            "[00:00:02.000] Priya (Hindi, translated): First\n[00:00:09.000] Ravi (Hindi, translated): Reply\n"
        );
    }

    #[test]
    fn translated_prompt_aligns_by_full_timestamp_for_same_second_clusters() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:02.500] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let mk = |id: &str| Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some(id.into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &mk("s2"),
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change_target(
            &mk("s3"),
            Change::Everywhere("Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        let only_second = "[00:00:02.500] Them (Hindi, translated): Second\n";
        assert_eq!(
            Labels::load(&f.meeting.folder).render(only_second.to_owned()),
            "[00:00:02.500] Ravi (Hindi, translated): Second\n"
        );
        let resegmented = "[00:00:02.300] Them (Hindi, translated): Merged\n";
        assert_eq!(
            Labels::load(&f.meeting.folder).render(resegmented.to_owned()),
            "[00:00:02.300] Them (Hindi, translated): Merged\n"
        );
    }

    #[test]
    fn routed_sample_owned_chunks_recover_cluster_names_without_ambiguous_overlap() {
        use crate::core::meeting_router::{english_fallback, jobs};
        let baseline = jobs::read_baseline(
            br#"{"source":"system","start_ms":2000,"end_ms":3000,"speaker":"s2","text":"Hello"}
{"source":"system","start_ms":3000,"end_ms":4000,"speaker":"s3","text":"World"}"#,
        )
        .unwrap();
        let mut routed =
            english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
        routed.segments[0].sources[0].chunk.id = "sample-0".into();
        routed.segments[0].sources[0].chunk.speaker = Some("Them".into());
        routed.segments[1].sources[0].chunk.id = "sample-1".into();
        routed.segments[1].sources[0].chunk.start = 2.5;
        routed.segments[1].sources[0].chunk.end = 3.5;
        routed.segments[1].sources[0].chunk.speaker = Some("Them".into());

        let mut labels = Labels::default();
        labels.names.insert("s2".into(), "Priya".into());
        labels.names.insert("s3".into(), "Ravi".into());
        labels.apply_routed(&mut routed);
        let who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
        assert_eq!(who, ["Priya", "Them"]);
    }

    #[test]
    fn renaming_multi_part_reused_cluster_scopes_to_targeted_recorded_speaker() {
        let raw = "[00:00:02.000] s1 (English): First\n[00:01:05.000] s1 (English): Second\n";
        let rec = "[00:00:02.000] Ana (English): First\n[00:01:05.000] Ben (English): Second\n";
        let rl = raw_lines(raw, 1000);
        let cl = raw_lines(rec, 1000);
        let t = Target {
            scope: None,
            shown: "Ana".into(),
            raw_speaker: Some("s1".into()),
            words: Words::of(rec),
            diarization: Some(Diarization::of(raw)),
        };
        let mut labels = Labels::default();
        labels.rename((&rl, &cl), &t, "Priya", Some("person-priya"));
        let rendered = labels.render_with_raw(raw, rec.to_owned());
        assert_eq!(
            rendered,
            "[00:00:02.000] Priya (English): First\n[00:01:05.000] Ben (English): Second\n"
        );
        assert_eq!(
            labels
                .line_people
                .get(&2)
                .and_then(|m| m.get("s1"))
                .map(String::as_str),
            Some("person-priya")
        );
        assert_eq!(labels.line_people.get(&65), None);
        assert_eq!(labels.names.get("s1"), None);
    }

    #[test]
    fn words_only_change_clears_line_links_and_keeps_whole_cluster_links() {
        let v1 = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s2 (English): Second\n";
        let v2 = "[00:00:02.000] s2 (English): Replacement\n[00:00:09.000] s2 (English): Second\n";
        let mut f = Fixture::with_transcript(v1);
        let t = |raw: &str, shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(
            &t(v1, "Them"),
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        f.change_target(
            &t(v1, "Priya"),
            Change::Lines(2..=2, "Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        fs::write(f.meeting.folder.join("english-transcript.md"), v2).unwrap();
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        f.meeting = Meeting::load(&f.meeting.folder).unwrap();
        assert_eq!(f.speakers(), ["Priya", "Priya"]);
        f.change_target(
            &t(v2, "Priya"),
            Change::Lines(9..=9, "Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s2"), "Them").as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s2"), "Them").as_deref(),
            Some("person-meera")
        );
    }

    #[test]
    fn same_millisecond_retained_raw_id_advances_alignment_cursor() {
        let raw = "[0:00:02.000] s2 (English): First\n[00:00:02.000] s3 (English): Second\n";
        let resolved = "[0:00:02.000] s2 (English): First\n[00:00:02.000] Them (English): Second\n";
        let mut labels = Labels::default();
        labels.names.insert("s2".into(), "Priya".into());
        assert_eq!(
            labels.render_with_raw(raw, resolved.to_owned()),
            "[0:00:02.000] Priya (English): First\n[00:00:02.000] Them (English): Second\n"
        );
    }

    #[test]
    fn person_link_requires_diarization_fingerprint_and_meeting_identity() {
        let raw = "[00:00:02.000] s2 (English): First\n[00:00:09.000] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        let no_diar = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s2".into()),
            words: Words::of(raw),
            diarization: None,
        };
        assert!(
            f.change_target(
                &no_diar,
                Change::Everywhere("Priya".into()),
                Some("person-priya"),
            )
            .is_err()
        );
        fs::remove_file(f.root.path().join("device.json")).unwrap();
        let with_diar = Target {
            diarization: Some(Diarization::of(raw)),
            ..no_diar.clone()
        };
        assert!(
            f.change_target(
                &with_diar,
                Change::Everywhere("Priya".into()),
                Some("person-priya"),
            )
            .is_err()
        );
        f.change_target(&with_diar, Change::Everywhere("Priya".into()), None)
            .unwrap();
        assert_eq!(f.speakers(), ["Priya", "Them"]);
    }

    #[test]
    fn legacy_line_reset_preserves_recorded_label_above_raw_cluster_name() {
        let raw = "[00:00:02.000] s3 (English): First\n[00:00:09.000] s3 (English): Second\n";
        let mut f = Fixture::with_transcript(raw);
        f.change("Them", Change::Lines(2..=2, "Ana".into()))
            .unwrap();
        let s3 = Target {
            scope: None,
            shown: "Them".into(),
            raw_speaker: Some("s3".into()),
            words: Words::of(raw),
            diarization: Some(Diarization::of(raw)),
        };
        f.change_target(&s3, Change::Everywhere("Ben".into()), Some("person-ben"))
            .unwrap();
        assert_eq!(f.speakers(), ["Ana", "Ben"]);
        f.change("Ana", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["Them", "Ben"]);
        assert_eq!(
            person_id(&f.meeting.folder, Some(2), Some("s3"), "Them"),
            None
        );
        assert_eq!(
            person_id(&f.meeting.folder, Some(9), Some("s3"), "Them").as_deref(),
            Some("person-ben")
        );
        f.change("Ben", Change::Reset).unwrap();
        assert_eq!(f.speakers(), ["Them", "Them"]);
        assert!(Labels::load(&f.meeting.folder).is_empty());
    }

    #[test]
    fn schema_1_recorded_label_name_survives_undiarized_retranscription() {
        let old = "[00:00:02.000] s2 (English): Hi\n";
        let new = "[00:00:02.000] Them (English): Hi\n";
        let f = Fixture::with_transcript(old);
        fs::write(
            f.meeting.folder.join(FILE),
            r#"{"schema":1,"names":{"Them":"Asha"}}"#,
        )
        .unwrap();
        let kept =
            Labels::without_lines(&f.meeting.folder, Some(&(new.into(), new.into())), |_| true)
                .unwrap()
                .expect("the schema 1 name is kept");
        let parsed: Labels = serde_json::from_slice(&kept).unwrap();
        assert_eq!(parsed.names.get("Them").map(String::as_str), Some("Asha"));
        assert!(parsed.people.is_empty());
    }

    #[test]
    fn person_link_edit_is_refused_when_its_unnumbered_target_is_gone() {
        let mut f = Fixture::new();
        let t = |shown: &str| Target {
            scope: None,
            shown: shown.into(),
            raw_speaker: None,
            words: Words::of(RAW),
            diarization: Some(Diarization::of(RAW)),
        };
        f.change("Them", Change::Everywhere("Asha".into())).unwrap();
        f.change("Asha", Change::Everywhere("Meera".into()))
            .unwrap();
        let err = f
            .change_target(
                &t("Asha"),
                Change::Everywhere("Kiran".into()),
                Some("person-kiran"),
            )
            .unwrap_err();
        assert!(err.starts_with("That line changed"), "{err}");
        assert_eq!(f.speakers(), ["You", "Meera", "Meera"]);
        f.change_target(
            &t("Meera"),
            Change::Everywhere("Kiran".into()),
            Some("person-kiran"),
        )
        .unwrap();
        assert_eq!(f.speakers(), ["You", "Kiran", "Kiran"]);
    }

    #[test]
    fn joined_prompt_transcript_keeps_names_through_per_part_speaker_tables() {
        use crate::core::meeting_parts::{Meeting as Joined, Part, Phase};
        let root = tempfile::tempdir().unwrap();
        let hex = root.path().join("hex");
        let prev = super::super::set_test_scoped_paths((
            Some(root.path().to_owned()),
            Some(hex.clone()),
            None,
        ));
        let raw = "[00:00:02.000] s1 (English): First\n[00:01:05.000] s1 (English): Second\n";
        let prepared =
            "[00:00:02.000] Ana (English): First\n[00:01:05.000] Ben (English): Second\n";
        let parts = [("100-1", "Ana"), ("200-2", "Ben")].map(|(id, name)| {
            fs::create_dir_all(hex.join(id)).unwrap();
            let rows = serde_json::json!([{"id":"s1","name":name,"from":"call_app"}]);
            let manifest = serde_json::json!({"status":"complete","speakers":rows});
            fs::write(hex.join(id).join("manifest.json"), manifest.to_string()).unwrap();
            Part {
                id: id.into(),
                started_ms: 0,
                duration_ms: 60_000,
            }
        });
        let joined = Joined {
            id: "100-1".into(),
            parts: parts.to_vec(),
            phase: Phase::Ended,
            requested_parts: 2,
            ..Default::default()
        };
        let record = root.path().join("local/meeting-parts/100-1.json");
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(&record, serde_json::to_vec(&joined).unwrap()).unwrap();
        let folder = meeting_parts::inputs(root.path()).join("100-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("english-transcript.md"), raw).unwrap();
        pin_fixture(
            root.path(),
            "100-1",
            raw,
            &[raw.find('\n').unwrap() + 1, raw.len()],
        );
        let saved = serde_json::json!({
            "schema": 2,
            "names": { "Ana": "Ana Silva", "Ben": "Ben Lin" },
            "words_fingerprint": Words::of(raw).hex(),
            "diarization_fingerprint": Diarization::of(raw).hex(),
            "cluster_fingerprints": cluster_fps(raw, prepared),
        });
        fs::write(folder.join(FILE), saved.to_string()).unwrap();
        let prompt = speakers::resolve_saved_transcript(&folder, raw.into());
        super::super::restore_test_scoped_paths(prev);
        assert_eq!(
            prompt,
            "[00:00:02.000] Ana_Silva (English): First\n[00:01:05.000] Ben_Lin (English): Second\n"
        );
    }

    const LEFT: &str = "[00:00:02.000] s1 (English): First\n";
    const RIGHT: &str = "[00:00:02.200] s1 (English): Second\n";

    fn joined_view(ends: &[usize], check: impl FnOnce(&Meeting)) {
        joined_fixture(LEFT, ends, check);
    }

    #[test]
    fn proven_recorded_rows_can_be_named_without_a_cluster() {
        for name in ["You", "Ana"] {
            let first = LEFT.replace("s1", name);
            joined_fixture(&first, &[first.len(), first.len() + RIGHT.len()], |m| {
                let target = line_target(m, 0).unwrap();
                assert_eq!(target.shown, name);
                assert!(target.raw_speaker.is_none());
                assert_eq!(target.scope.as_ref().unwrap().row.part_id, "100-1");
                assert!(
                    change_target(
                        m,
                        &target,
                        Change::Lines(2..=2, "Alex".into()),
                        Some("alex")
                    )
                    .is_err()
                );
                change_target(m, &target, Change::Lines(2..=2, "Alex".into()), None).unwrap();
            });
        }
    }

    fn save(path: std::path::PathBuf, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn joined_fixture(first: &str, ends: &[usize], check: impl FnOnce(&Meeting)) {
        joined_pair_fixture(first, RIGHT, ends, check);
    }

    fn joined_pair_fixture(
        first: &str,
        second: &str,
        ends: &[usize],
        check: impl FnOnce(&Meeting),
    ) {
        use crate::core::meeting_parts::{Meeting as Joined, Part, Phase};
        let root = tempfile::tempdir().unwrap();
        let st = root.path();
        let hex = st.join("hex");
        let id = "100-1";
        let folder = meeting_parts::inputs(st).join(id);
        let raw = format!("{first}{second}");
        let parts = [id, "200-2"].map(|id| Part {
            id: id.into(),
            started_ms: 0,
            duration_ms: 2200,
        });
        let session = Joined {
            id: id.into(),
            parts: parts.to_vec(),
            phase: Phase::Ended,
            requested_parts: 2,
            ..Default::default()
        };

        save(
            st.join("device.json"),
            br#"{"id":"11111111111111111111111111111111","name":"fixture"}"#,
        );
        save(
            st.join("local/meeting-parts/100-1.json"),
            &serde_json::to_vec(&session).unwrap(),
        );
        save(folder.join("manifest.json"), br#"{"status":"complete"}"#);
        save(folder.join("english-summary.json"), b"{}");
        save(folder.join("english-transcript.md"), raw.as_bytes());
        pin_fixture(st, id, &raw, ends);
        let prev = super::super::set_test_scoped_paths((Some(st.into()), Some(hex.clone()), None));
        let (views, _) = meetings::scan_catalog(st, &hex, &st.join("peers"));
        check(views.iter().find(|m| m.id == id).unwrap());
        super::super::restore_test_scoped_paths(prev);
    }

    fn pin_fixture(st: &Path, id: &str, raw: &str, ends: &[usize]) {
        let reading = serde_json::to_vec(&serde_json::json!({
            "text":raw, "parts":[[id,"one"],["200-2","two"]], "part_ends":ends, "reasons":[]
        }))
        .unwrap();
        let revision = blake3::hash(&reading).to_hex().to_string();
        save(
            st.join(format!("local/joined-transcripts/{id}/{revision}.json")),
            &reading,
        );
        save(
            crate::core::notes::queue::job_path(st, id),
            &serde_json::to_vec(&serde_json::json!({
                "state":"queued","attempts":0,"model":"","instructions":"","updated_at":0,
                "message":"","transcript_revision":revision
            }))
            .unwrap(),
        );
    }

    #[test]
    fn joined_rows_keep_same_second_clusters_distinct() {
        joined_view(&[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let table = displayed_rows(m).unwrap();
            assert_eq!(table.rows.len(), m.lines.len());
            compare(m);
            let left = line_target(m, 0).unwrap().scope.unwrap();
            let right = line_target(m, 1).unwrap().scope.unwrap();
            assert_eq!(left.row.part_id, "100-1");
            assert_eq!(right.row.part_id, "200-2");
            assert_eq!(left.row.raw, "s1");
            assert_eq!(left.row.raw, right.row.raw);
            assert_eq!((left.row.ms, right.row.ms), (2000, 2200));
            assert_eq!((left.row.second, right.row.second), (2, 2));
            assert_eq!(left.revision, right.revision);
            assert_ne!(left, right);
            let target = line_target(m, 0).unwrap();
            let job = crate::core::notes::queue::job_path(&super::super::state_dir(), &m.id);
            fs::remove_file(job).unwrap();
            assert!(line_target(m, 0).is_none());
            assert!(change_target(m, &target, Change::Everywhere("Alex".into()), None).is_err());
            assert!(!m.folder.join(FILE).exists());
        });
    }

    #[test]
    fn identical_text_with_a_new_part_boundary_invalidates_the_displayed_view() {
        joined_view(&[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let target = line_target(m, 0).unwrap();
            let state = super::super::state_dir();
            pin_fixture(
                &state,
                &m.id,
                &format!("{LEFT}{RIGHT}"),
                &[0, LEFT.len() + RIGHT.len()],
            );
            let (views, _) =
                meetings::scan_catalog(&state, &super::super::meetings_dir(), &state.join("peers"));
            let fresh = views.iter().find(|v| v.id == m.id).unwrap();
            assert_eq!(
                line_target(fresh, 0).unwrap().scope.unwrap().row.part_id,
                "200-2"
            );
            assert!(line_target(m, 0).is_none());
            assert!(change_target(m, &target, Change::Everywhere("Alex".into()), None).is_err());
            assert!(!m.folder.join(FILE).exists());
        });
    }

    #[test]
    fn missing_or_broken_spans_leave_text_without_targets() {
        for ends in [
            vec![],
            vec![1, LEFT.len() + RIGHT.len()],
            vec![LEFT.len(), LEFT.len()],
        ] {
            joined_view(&ends, |m| {
                assert_eq!(m.lines.len(), 2);
                assert!(displayed_rows(m).is_none());
                let saved = serde_json::json!({
                    "schema":2, "people":{"s1":"alex"}, "names":{"s1":"Alex"},
                    "words_fingerprint":Words::of(&m.transcript_raw).hex(),
                    "diarization_fingerprint":Diarization::of(&format!("{LEFT}{RIGHT}")).hex()
                });
                fs::write(m.folder.join(FILE), saved.to_string()).unwrap();
                assert_eq!(person_id(&m.folder, Some(2), Some("s1"), "Them"), None);
                assert!(bound_speakers(&m.folder).is_empty());
                compare(m);
                assert!(line_target(m, 0).is_none());
                assert!(line_target(m, 1).is_none());
            });
        }
    }

    fn scoped_json(raw: &str, scopes: serde_json::Value) -> String {
        serde_json::json!({
            "schema": 4,
            "names": {},
            "lines": {},
            "words_fingerprint": Words::of(raw).hex(),
            "diarization_fingerprint": Diarization::of(raw).hex(),
            "scopes": scopes
        })
        .to_string()
    }

    #[test]
    fn schema_4_validation_and_older_readers_refuse_writes() {
        joined_view(&[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let folder = &m.folder;
            let table = displayed_rows(m).unwrap();
            let fps = scope_fps(&table);
            let left_fp = &fps[&("100-1".into(), SpeakerKey::Cluster("s1".into()))];
            let valid = scoped_json(
                &format!("{LEFT}{RIGHT}"),
                serde_json::json!([{
                    "part_id": "100-1",
                    "speaker": { "kind": "cluster", "value": "s1" },
                    "fingerprint": left_fp,
                    "whole": { "kind": "named", "name": "Priya", "person": "person-priya" }
                }]),
            );
            fs::write(folder.join(FILE), &valid).unwrap();
            assert_eq!(
                Labels::read_supported(folder, 2).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(
                Labels::read_supported(folder, 3).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            let mut unscoped = Labels::read(folder).unwrap();
            assert_eq!(
                unscoped.save(folder).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), valid);
            let future = r#"{"schema":99,"names":{},"lines":{}}"#;
            fs::write(folder.join(FILE), future).unwrap();
            let target = line_target(m, 0).unwrap();
            assert!(
                change_target(m, &target, Change::Everywhere("Alex".into()), None)
                    .unwrap_err()
                    .contains("Update Sidenote")
            );
            assert_eq!(
                Labels::without_lines(folder, None, |_| true)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), future);
            let mut bad_cases = vec![
                scoped_json(
                    &format!("{LEFT}{RIGHT}"),
                    serde_json::json!([
                        {"part_id": "100-1", "speaker": {"kind": "cluster", "value": "s1"}, "fingerprint": left_fp},
                        {"part_id": "100-1", "speaker": {"kind": "cluster", "value": "s1"}, "fingerprint": left_fp}
                    ]),
                ),
                scoped_json(
                    &format!("{LEFT}{RIGHT}"),
                    serde_json::json!([{
                        "part_id": "100-1",
                        "speaker": {"kind": "cluster", "value": "s1"},
                        "fingerprint": left_fp,
                        "whole": {"kind": "recorded_mask"}
                    }]),
                ),
                serde_json::json!({
                    "schema": 4,
                    "names": {"Them": "Priya"},
                    "lines": {},
                    "scopes": []
                })
                .to_string(),
                serde_json::json!({
                    "schema": 2,
                    "names": {},
                    "lines": {},
                    "scopes": [{
                        "part_id": "100-1",
                        "speaker": {"kind": "cluster", "value": "s1"},
                        "fingerprint": left_fp
                    }]
                })
                .to_string(),
            ];
            bad_cases.push(format!(
                r#"{{"schema":4,"names":{{}},"lines":{{}},"scopes":[{{"part_id":"100-1","speaker":{{"kind":"cluster","value":"s1"}},"fingerprint":"{left_fp}","lines":{{"2":{{"kind":"recorded_mask"}},"02":{{"kind":"named","name":"Ravi"}}}}}}]}}"#
            ));
            bad_cases.push(format!(
                r#"{{"schema":4,"names":{{}},"lines":{{}},"scopes":[{{"part_id":"100-1","speaker":{{"kind":"cluster","value":"s1"}},"fingerprint":"{left_fp}","lines":{{"2":{{"kind":"recorded_mask"}},"2":{{"kind":"named","name":"Ravi"}}}}}}]}}"#
            ));
            for bad in bad_cases {
                fs::write(folder.join(FILE), &bad).unwrap();
                assert!(Labels::read(folder).is_err(), "{bad}");
                assert!(Labels::load(folder).is_empty());
                assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), bad);
            }
        });
        let standalone = Fixture::new();
        fs::write(
            standalone.meeting.folder.join(FILE),
            scoped_json(
                RAW,
                serde_json::json!([{
                    "part_id": "100-1",
                    "speaker": {"kind": "recorded", "value": "Them"},
                    "fingerprint": "abc",
                    "whole": {"kind": "named", "name": "Priya", "person": "person-priya"}
                }]),
            ),
        )
        .unwrap();
        assert!(Labels::load(&standalone.meeting.folder).is_empty());
    }

    #[test]
    fn schema_4_resolver_isolates_parts_honors_mask_and_stops_on_unlinked_name() {
        joined_fixture(LEFT, &[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let folder = &m.folder;
            let raw = format!("{LEFT}{RIGHT}");
            let table = displayed_rows(m).unwrap();
            let fps = scope_fps(&table);
            let left_key = SpeakerKey::Cluster("s1".into());
            let right_key = SpeakerKey::Cluster("s1".into());
            let left_fp = &fps[&("100-1".into(), left_key.clone())];
            let right_fp = &fps[&("200-2".into(), right_key.clone())];
            fs::write(
                folder.join(FILE),
                scoped_json(
                    &raw,
                    serde_json::json!([
                        {
                            "part_id": "100-1",
                            "speaker": {"kind": "cluster", "value": "s1"},
                            "fingerprint": left_fp,
                            "whole": {"kind": "named", "name": "Priya", "person": "person-priya"},
                            "lines": {"2": {"kind": "recorded_mask"}}
                        },
                        {
                            "part_id": "200-2",
                            "speaker": {"kind": "cluster", "value": "s1"},
                            "fingerprint": right_fp,
                            "whole": {"kind": "named", "name": "Ravi"}
                        }
                    ]),
                ),
            )
            .unwrap();
            let labels = Labels::load(folder);
            assert_eq!(labels.shown_scoped(2, "100-1", &left_key, "Them"), "Them");
            assert_eq!(labels.person_scoped(Some(2), "100-1", &left_key), None);
            assert_eq!(
                labels.person_scoped(None, "100-1", &left_key).as_deref(),
                Some("person-priya")
            );
            assert_eq!(labels.shown_scoped(2, "200-2", &right_key, "Them"), "Ravi");
            assert_eq!(labels.person_scoped(Some(2), "200-2", &right_key), None);
            assert_eq!(person_id(folder, Some(2), Some("s1"), "Them"), None);
            assert!(bound_speakers(folder).is_empty());
            assert!(is_given(folder, "Priya"));
            assert!(is_given(folder, "Ravi"));
            assert!(!is_given(folder, "Them"));
            let rendered = labels.render(raw);
            assert_eq!(
                rendered,
                "[00:00:02.000] Them (English): First\n[00:00:02.200] Ravi (English): Second\n"
            );
            assert_eq!(
                labels.render(LEFT.replace("s1", "Them")),
                LEFT.replace("s1", "Them")
            );
        });
        let right_same = RIGHT.replace("02.200", "02.000");
        joined_pair_fixture(
            LEFT,
            &right_same,
            &[LEFT.len(), LEFT.len() + right_same.len()],
            |m| {
                let folder = &m.folder;
                let raw = format!("{LEFT}{right_same}");
                let table = displayed_rows(m).unwrap();
                let fps = scope_fps(&table);
                let k = SpeakerKey::Cluster("s1".into());
                let left_fp = &fps[&("100-1".into(), k.clone())];
                let right_fp = &fps[&("200-2".into(), k.clone())];
                fs::write(
                folder.join(FILE),
                scoped_json(
                    &raw,
                    serde_json::json!([
                        {
                            "part_id": "100-1",
                            "speaker": {"kind": "cluster", "value": "s1"},
                            "fingerprint": left_fp,
                            "whole": {"kind": "named", "name": "Priya", "person": "person-priya"}
                        },
                        {
                            "part_id": "200-2",
                            "speaker": {"kind": "cluster", "value": "s1"},
                            "fingerprint": right_fp,
                            "whole": {"kind": "named", "name": "Ravi", "person": "person-ravi"}
                        }
                    ]),
                ),
            )
            .unwrap();
                let labels = Labels::load(folder);
                assert_eq!(
                    labels.render(raw),
                    format!(
                        "{}{}",
                        LEFT.replace("s1", "Priya"),
                        right_same.replace("s1", "Ravi")
                    )
                );
                assert_eq!(
                    labels.render(LEFT.replace("s1", "Them")),
                    LEFT.replace("s1", "Them")
                );
            },
        );
    }

    #[test]
    fn schema_4_reconcile_isolates_parts_and_drops_masked_whole_on_words_change() {
        let mk_row = |part: &str, raw: &str, ms: u64, index: usize| JoinedRow {
            part_id: part.into(),
            raw: raw.into(),
            recorded: "Them".into(),
            ms,
            second: ms / 1000,
            index,
        };
        let before = JoinedRows {
            revision: "r1".into(),
            rows: vec![
                mk_row("100-1", "s1", 2000, 0),
                mk_row("200-2", "s1", 2200, 1),
            ],
        };
        let fps = scope_fps(&before);
        let key = SpeakerKey::Cluster("s1".into());
        let mut labels = Labels {
            schema: SCHEMA_SCOPED,
            scopes: vec![
                ScopedRecord {
                    part_id: "100-1".into(),
                    speaker: key.clone(),
                    fingerprint: fps[&("100-1".into(), key.clone())].clone(),
                    whole: Some(Entry::Named {
                        name: "Priya".into(),
                        person: Some("person-priya".into()),
                    }),
                    lines: BTreeMap::from([(2, Entry::RecordedMask)]),
                },
                ScopedRecord {
                    part_id: "200-2".into(),
                    speaker: key.clone(),
                    fingerprint: fps[&("200-2".into(), key.clone())].clone(),
                    whole: Some(Entry::Named {
                        name: "Ravi".into(),
                        person: Some("person-ravi".into()),
                    }),
                    lines: BTreeMap::new(),
                },
            ],
            ..Labels::default()
        };
        let right_changed = JoinedRows {
            revision: "r2".into(),
            rows: vec![
                mk_row("100-1", "s1", 2000, 0),
                mk_row("200-2", "s2", 2200, 1),
            ],
        };
        let mut after_right = labels.clone();
        after_right.reconcile_scopes(&right_changed, true);
        assert_eq!(after_right.scopes.len(), 1);
        assert_eq!(after_right.scopes[0].part_id, "100-1");

        labels.reconcile_scopes(&before, false);
        assert_eq!(labels.scopes.len(), 1);
        assert_eq!(labels.scopes[0].part_id, "200-2");
    }

    fn reload_joined(state: &Path, id: &str) -> Meeting {
        let (views, _) =
            meetings::scan_catalog(state, &super::super::meetings_dir(), &state.join("peers"));
        views.into_iter().find(|m| m.id == id).unwrap()
    }

    #[test]
    fn joined_same_second_round_trip_saved_ask_and_routed() {
        let s2 = "[00:00:02.500] s2 (English): Third\n";
        let right = format!("{RIGHT}{s2}");
        joined_pair_fixture(LEFT, &right, &[LEFT.len(), LEFT.len() + right.len()], |m| {
            let state = super::super::state_dir();
            let raw = format!("{LEFT}{right}");
            let left_t = line_target(m, 0).unwrap();
            change_target(
                m,
                &left_t,
                Change::Everywhere("Priya".into()),
                Some("person-priya"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Priya", "Them", "Them"]);
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(m.folder.join(FILE)).unwrap()).unwrap();
            assert_eq!(saved["schema"], 4);
            assert_eq!(saved["names"], serde_json::json!({}));
            assert_eq!(saved["lines"], serde_json::json!({}));

            let right_t = line_target(&m, 1).unwrap();
            change_target(
                &m,
                &right_t,
                Change::Lines(2..=2, "Ravi".into()),
                Some("person-ravi"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Priya", "Ravi", "Them"]);
            let labels = Labels::load(&m.folder);
            let s1 = SpeakerKey::Cluster("s1".into());
            assert_eq!(
                labels.person_scoped(Some(2), "100-1", &s1).as_deref(),
                Some("person-priya")
            );
            assert_eq!(
                labels.person_scoped(Some(2), "200-2", &s1).as_deref(),
                Some("person-ravi")
            );
            assert_eq!(
                labels.person_scoped(Some(2), "200-2", &SpeakerKey::Cluster("s2".into())),
                None
            );
            let ask = speakers::resolve_saved_transcript(&m.folder, raw);
            assert!(ask.contains("[00:00:02.000] Priya (English): First"));
            assert!(ask.contains("[00:00:02.200] Ravi (English): Second"));
            assert!(ask.contains("[00:00:02.500] Them (English): Third"));

            use crate::core::meeting_router::{english_fallback, jobs};
            let baseline = jobs::read_baseline(
                br#"{"source":"system","start_ms":2000,"end_ms":2100,"speaker":"s1","text":"First"}
{"source":"system","start_ms":2200,"end_ms":2300,"speaker":"s1","text":"Second"}"#,
            )
            .unwrap();
            let mut routed =
                english_fallback(&baseline, &Default::default(), "fixture".into(), "fixture");
            labels.apply_routed(&mut routed);
            let routed_who: Vec<_> = routed.original_lines().into_iter().map(|l| l.who).collect();
            assert_eq!(routed_who, ["Priya", "Ravi"]);
        });
    }

    #[test]
    fn replay_pr_1408_findings_targeted_resets_and_stale_ui() {
        joined_view(&[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let state = super::super::state_dir();
            let raw = format!("{LEFT}{RIGHT}");
            let stale_left = line_target(m, 0).unwrap();
            change(
                m,
                "Them",
                Words::of(&m.transcript_raw),
                Change::Everywhere("Ravi".into()),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Ravi", "Ravi"]);
            assert!(
                change_target(&m, &stale_left, Change::Everywhere("Bad".into()), None).is_err()
            );

            let left_ravi = line_target(&m, 0).unwrap();
            change_target(
                &m,
                &left_ravi,
                Change::Lines(2..=2, "Priya".into()),
                Some("person-priya"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Priya", "Ravi"]);
            let s1 = SpeakerKey::Cluster("s1".into());
            let labels = Labels::load(&m.folder);
            assert_eq!(
                labels.person_scoped(Some(2), "100-1", &s1).as_deref(),
                Some("person-priya")
            );
            assert_eq!(labels.person_scoped(Some(2), "200-2", &s1), None);

            let left_priya = line_target(&m, 0).unwrap();
            change_target(&m, &left_priya, Change::Everywhere("Meera".into()), None).unwrap();
            let m = reload_joined(&state, &m.id);
            assert_eq!(
                Labels::load(&m.folder).person_scoped(Some(2), "100-1", &s1),
                None
            );

            let left_meera = line_target(&m, 0).unwrap();
            change_target(&m, &left_meera, Change::ResetLines(2..=2), None).unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Them", "Ravi"]);

            let mut seeded = Labels::load(&m.folder);
            let fps = scope_fps(&displayed_rows(&m).unwrap());
            seeded.scopes = ["100-1", "200-2"]
                .into_iter()
                .map(|part| ScopedRecord {
                    part_id: part.into(),
                    speaker: s1.clone(),
                    fingerprint: fps[&(part.into(), s1.clone())].clone(),
                    whole: Some(Entry::Named {
                        name: "Zed".into(),
                        person: Some("person-zed".into()),
                    }),
                    lines: BTreeMap::from([(
                        2,
                        Entry::Named {
                            name: "Priya".into(),
                            person: Some("person-priya".into()),
                        },
                    )]),
                })
                .collect();
            seeded.words_fingerprint = Some(Words::of(&raw).hex());
            seeded.diarization_fingerprint = Some(Diarization::of(&raw).hex());
            seeded.scoped = true;
            seeded.save(&m.folder).unwrap();
            let m = reload_joined(&state, &m.id);
            change(&m, "Priya", Words::of(&m.transcript_raw), Change::Reset).unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Them", "Them"]);
            let after = Labels::load(&m.folder);
            assert_eq!(after.person_scoped(Some(2), "100-1", &s1), None);
            assert_eq!(after.person_scoped(Some(2), "200-2", &s1), None);

            let mut peer = m;
            peer.device = Some("other".into());
            let before = fs::read(peer.folder.join(FILE)).unwrap();
            assert!(
                change(
                    &peer,
                    "Them",
                    Words::of(&peer.transcript_raw),
                    Change::Everywhere("Peer".into()),
                )
                .is_err()
            );
            assert_eq!(fs::read(peer.folder.join(FILE)).unwrap(), before);
        });
    }

    #[test]
    fn migration_first_join_guard_without_lines_and_allowlist() {
        joined_view(&[LEFT.len(), LEFT.len() + RIGHT.len()], |m| {
            let folder = &m.folder;
            let raw = format!("{LEFT}{RIGHT}");
            let v1 = r#"{"schema":1,"names":{"Them":"Asha"}}"#;
            fs::write(folder.join(FILE), v1).unwrap();
            assert!(Labels::load(folder).is_empty());

            let fps = cluster_fps(&raw, &raw);
            let v2_ambig = serde_json::json!({
                "schema": 2,
                "names": {"s1": "Ambig", "s1\u{001f}Them": "Pair"},
                "people": {"s1": "person-ambig"},
                "words_fingerprint": Words::of(&raw).hex(),
                "diarization_fingerprint": Diarization::of(&raw).hex(),
                "cluster_fingerprints": fps
            });
            fs::write(folder.join(FILE), v2_ambig.to_string()).unwrap();
            assert!(Labels::load(folder).is_empty());

            let state = super::super::state_dir();
            let v2_legacy = serde_json::json!({"schema": 2, "names": {"Them": "Old"}, "lines": {}});
            fs::write(folder.join(FILE), v2_legacy.to_string()).unwrap();
            guard_first_join(&state, &m.id, folder, 1).unwrap();
            assert_eq!(
                fs::read_to_string(folder.join(FILE)).unwrap(),
                v2_legacy.to_string()
            );
            guard_first_join(&state, &m.id, folder, 2).unwrap();
            let guarded: serde_json::Value =
                serde_json::from_slice(&fs::read(folder.join(FILE)).unwrap()).unwrap();
            assert_eq!(guarded["schema"], 4);
            assert_eq!(guarded["names"], serde_json::json!({}));
            assert_eq!(guarded["lines"], serde_json::json!({}));

            let future = r#"{"schema":99,"names":{},"lines":{}}"#;
            fs::write(folder.join(FILE), future).unwrap();
            assert_eq!(
                guard_first_join(&state, &m.id, folder, 2)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported
            );
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), future);

            let t_left = line_target(m, 0).unwrap();
            fs::remove_file(folder.join(FILE)).unwrap();
            change_target(
                m,
                &t_left,
                Change::Everywhere("Priya".into()),
                Some("person-priya"),
            )
            .unwrap();
            assert!(
                Labels::without_lines(folder, Some(&("changed".into(), "changed".into())), |_| {
                    true
                })
                .unwrap()
                .is_none()
            );
            let kept = Labels::without_lines(folder, Some(&(raw.clone(), raw)), |_| true)
                .unwrap()
                .unwrap();
            let parsed: Labels = serde_json::from_slice(&kept).unwrap();
            assert_eq!(parsed.schema, 4);
            assert_eq!(parsed.scopes.len(), 1);
        });
        let stignore = include_str!("../../docs/sync/meetings.stignore");
        assert!(!stignore.contains(FILE));
    }

    #[test]
    fn write_joined_migrates_provable_entries_rolls_back_and_recovers_crash() {
        let right = RIGHT.replace("s1", "s2");
        joined_pair_fixture(LEFT, &right, &[LEFT.len(), LEFT.len() + right.len()], |m| {
            let state = super::super::state_dir();
            let hex = super::super::meetings_dir();
            let folder = &m.folder;
            let raw = format!("{LEFT}{right}");
            let fps = cluster_fps(&raw, &raw);
            let legacy = serde_json::json!({
                "schema": 2,
                "names": {"s1": "Priya"},
                "people": {"s1": "person-priya"},
                "words_fingerprint": Words::of(&raw).hex(),
                "diarization_fingerprint": Diarization::of(&raw).hex(),
                "cluster_fingerprints": fps
            })
            .to_string();
            fs::write(folder.join(FILE), &legacy).unwrap();

            let fail = write_joined((&state, &hex), &m.id, folder, 2, raw.as_bytes(), || {
                Err::<(), _>(io::Error::other("publish failed"))
            });
            assert!(fail.is_err());
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), legacy);
            assert!(!folder.join(FIRST_JOIN_BACKUP).exists());

            let next_raw = format!("{raw}[00:00:03.000] s2 (English): Later\n");
            let backup = FirstJoinBackup {
                previous: legacy.clone(),
                target_hash: blake3::hash(next_raw.as_bytes()).to_hex().to_string(),
            };
            store_io::write(&folder.join(FIRST_JOIN_BACKUP), &backup).unwrap();
            let crashed = Labels {
                schema: SCHEMA_SCOPED,
                scoped: true,
                ..Labels::default()
            };
            store_io::write(&folder.join(FILE), &crashed).unwrap();
            assert_eq!(
                Labels::load_in((&state, &hex), folder).shown_scoped(
                    2,
                    "100-1",
                    &SpeakerKey::Cluster("s1".into()),
                    "Them"
                ),
                "Priya"
            );
            recover_first_join(folder).unwrap();
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), legacy);
            assert!(!folder.join(FIRST_JOIN_BACKUP).exists());

            write_joined((&state, &hex), &m.id, folder, 2, raw.as_bytes(), || Ok(())).unwrap();
            let migrated: Labels = Labels::read(folder).unwrap();
            assert_eq!(migrated.schema, SCHEMA_SCOPED);
            assert!(migrated.names.is_empty());
            assert_eq!(migrated.scopes.len(), 1);
            assert_eq!(migrated.scopes[0].part_id, "100-1");
            assert_eq!(
                Labels::load_in((&state, &hex), folder).shown_scoped(
                    2,
                    "100-1",
                    &SpeakerKey::Cluster("s1".into()),
                    "Them"
                ),
                "Priya"
            );

            let saved_v4 = fs::read_to_string(folder.join(FILE)).unwrap();
            write_joined((&state, &hex), &m.id, folder, 2, raw.as_bytes(), || Ok(())).unwrap();
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), saved_v4);
        });
    }

    #[test]
    fn stale_pressed_row_does_not_edit_other_row_in_same_scope() {
        let first = format!("{LEFT}[00:00:05.000] s1 (English): Followup\n");
        let right = RIGHT.replace("s1", "s2");
        joined_pair_fixture(
            &first,
            &right,
            &[first.len(), first.len() + right.len()],
            |m| {
                let state = super::super::state_dir();
                let row0 = line_target(m, 0).unwrap();
                change_target(m, &row0, Change::Everywhere("Ravi".into()), None).unwrap();
                let stale_m = reload_joined(&state, &m.id);
                let stale_row0 = line_target(&stale_m, 0).unwrap();
                assert_eq!(stale_row0.shown, "Ravi");
                change_target(
                    &stale_m,
                    &stale_row0,
                    Change::Lines(2..=2, "Priya".into()),
                    None,
                )
                .unwrap();
                let err = change_target(
                    &stale_m,
                    &stale_row0,
                    Change::Everywhere("Meera".into()),
                    None,
                );
                assert!(err.is_err());
                let after = reload_joined(&state, &m.id);
                assert_eq!(after.lines[0].who, "Priya");
                assert_eq!(after.lines[1].who, "Ravi");
            },
        );
    }

    #[test]
    fn ambiguous_raw_speaker_suppresses_suggestions_in_joined_meetings() {
        use crate::core::recognition::{
            ParticipantSignalSource, SignalContext, sources::TranscriptCueScanner,
        };
        let intro = "[00:00:02.000] s1 (English): Hi, I'm Priya Nair.\n";
        let domains = BTreeMap::new();
        let graph = crate::core::graph::GraphSnapshot::default();
        let aff = crate::core::people::Affiliations::default();
        let orgs = crate::core::orgs::OrgsSnapshot::default();
        let ctx = SignalContext {
            graph: &graph,
            affiliations: &aff,
            org_domains: &domains,
            orgs: &orgs,
        };
        joined_pair_fixture(
            intro,
            RIGHT,
            &[intro.len(), intro.len() + RIGHT.len()],
            |m| {
                let raw = format!("{intro}{RIGHT}");
                assert!(is_ambiguous_raw_speaker(m, "s1"));
                assert!(
                    !SuggestionView::new(m, raw)
                        .unwrap()
                        .raw_speaker_unique("s1")
                );
                assert!(
                    TranscriptCueScanner
                        .extract(m, &ctx)
                        .iter()
                        .all(|s| s.target_speaker.as_deref() != Some("s1"))
                );
            },
        );
        let right = RIGHT.replace("s1", "s2");
        joined_pair_fixture(
            intro,
            &right,
            &[intro.len(), intro.len() + right.len()],
            |m| {
                let raw = format!("{intro}{right}");
                assert!(!is_ambiguous_raw_speaker(m, "s1"));
                assert!(
                    SuggestionView::new(m, raw)
                        .unwrap()
                        .raw_speaker_unique("s1")
                );
                assert!(TranscriptCueScanner.extract(m, &ctx).iter().any(|s| {
                    s.target_speaker.as_deref() == Some("s1")
                        && s.candidate_name.as_deref() == Some("Priya Nair")
                }));
            },
        );
        let standalone = Fixture::new();
        assert!(!is_ambiguous_raw_speaker(&standalone.meeting, "s1"));
    }

    fn write_part_manifest(hex: &Path, id: &str, name: &str) {
        let manifest = serde_json::json!({
            "status": "complete",
            "speakers": [{"id": "s1", "name": name, "from": "call_app"}]
        });
        save(
            hex.join(id).join("manifest.json"),
            manifest.to_string().as_bytes(),
        );
    }

    fn pin_parts_fixture(st: &Path, id: &str, raw: &str, parts: &[&str], ends: &[usize]) {
        let entries: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| (*p, format!("rev-{i}")))
            .collect();
        let reading = serde_json::to_vec(&serde_json::json!({
            "text": raw, "parts": entries, "part_ends": ends, "reasons": []
        }))
        .unwrap();
        let revision = blake3::hash(&reading).to_hex().to_string();
        save(
            st.join(format!("local/joined-transcripts/{id}/{revision}.json")),
            &reading,
        );
        save(
            crate::core::notes::queue::job_path(st, id),
            &serde_json::to_vec(&serde_json::json!({
                "state": "queued", "attempts": 0, "model": "", "instructions": "",
                "updated_at": 0, "message": "", "transcript_revision": revision
            }))
            .unwrap(),
        );
    }

    #[test]
    fn joined_same_cluster_distinct_recorded_labels_edit_and_reload() {
        use crate::core::meeting_parts::{Meeting as Joined, Part, Phase};
        let root = tempfile::tempdir().unwrap();
        let st = root.path();
        let hex = st.join("hex");
        let id = "100-1";
        let folder = meeting_parts::inputs(st).join(id);
        let first = "[00:00:02.000] s1 (English): First\n[00:00:05.000] s1 (English): Second\n";
        let second = "[00:00:02.200] s1 (English): Third\n[00:00:06.200] s1 (English): Fourth\n";
        let raw = format!("{first}{second}");
        write_part_manifest(&hex, "100-1", "Ana");
        write_part_manifest(&hex, "200-2", "Ben");
        let session = Joined {
            id: id.into(),
            parts: [id, "200-2"]
                .map(|p| Part {
                    id: p.into(),
                    started_ms: 0,
                    duration_ms: 7000,
                })
                .to_vec(),
            phase: Phase::Ended,
            requested_parts: 2,
            ..Default::default()
        };
        save(
            st.join("device.json"),
            br#"{"id":"11111111111111111111111111111111","name":"fixture"}"#,
        );
        save(
            st.join("local/meeting-parts/100-1.json"),
            &serde_json::to_vec(&session).unwrap(),
        );
        save(folder.join("manifest.json"), br#"{"status":"complete"}"#);
        save(folder.join("english-summary.json"), b"{}");
        save(folder.join("english-transcript.md"), raw.as_bytes());
        pin_fixture(st, id, &raw, &[first.len(), raw.len()]);
        let prev = super::super::set_test_scoped_paths((Some(st.into()), Some(hex.clone()), None));
        let (views, _) = meetings::scan_catalog(st, &hex, &st.join("peers"));
        let m = views.iter().find(|v| v.id == id).unwrap();
        let s1 = SpeakerKey::Cluster("s1".into());
        let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Ana", "Ana", "Ben", "Ben"]);

        let left_t = line_target(m, 0).unwrap();
        assert_eq!(left_t.shown, "Ana");
        assert_eq!(left_t.scope.as_ref().unwrap().row.part_id, "100-1");
        assert_eq!(left_t.scope.as_ref().unwrap().row.recorded, "Ana");
        change_target(
            m,
            &left_t,
            Change::Everywhere("Priya".into()),
            Some("person-priya"),
        )
        .unwrap();
        let m = reload_joined(st, id);
        let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Priya", "Priya", "Ben", "Ben"]);
        assert_eq!(person_id(&m.folder, Some(2), Some("s1"), "Ana"), None);
        let labels = Labels::load(&m.folder);
        assert_eq!(
            labels.person_scoped(None, "100-1", &s1).as_deref(),
            Some("person-priya")
        );
        assert_eq!(labels.person_scoped(None, "200-2", &s1), None);

        let left_line = line_target(&m, 0).unwrap();
        change_target(
            &m,
            &left_line,
            Change::Lines(2..=2, "Meera".into()),
            Some("person-meera"),
        )
        .unwrap();
        let m = reload_joined(st, id);
        let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Meera", "Priya", "Ben", "Ben"]);

        let right_t = line_target(&m, 2).unwrap();
        assert_eq!(right_t.shown, "Ben");
        assert_eq!(right_t.scope.as_ref().unwrap().row.part_id, "200-2");
        assert_eq!(right_t.scope.as_ref().unwrap().row.recorded, "Ben");
        change_target(
            &m,
            &right_t,
            Change::Everywhere("Ravi".into()),
            Some("person-ravi"),
        )
        .unwrap();
        let m = reload_joined(st, id);
        let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Meera", "Priya", "Ravi", "Ravi"]);

        let right_line = line_target(&m, 3).unwrap();
        change_target(
            &m,
            &right_line,
            Change::Lines(6..=6, "Kiran".into()),
            Some("person-kiran"),
        )
        .unwrap();
        let m = reload_joined(st, id);
        let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
        assert_eq!(who, ["Meera", "Priya", "Ravi", "Kiran"]);
        let labels = Labels::load(&m.folder);
        assert_eq!(
            labels.person_scoped(Some(2), "100-1", &s1).as_deref(),
            Some("person-meera")
        );
        assert_eq!(
            labels.person_scoped(Some(5), "100-1", &s1).as_deref(),
            Some("person-priya")
        );
        assert_eq!(
            labels.person_scoped(Some(2), "200-2", &s1).as_deref(),
            Some("person-ravi")
        );
        assert_eq!(
            labels.person_scoped(Some(6), "200-2", &s1).as_deref(),
            Some("person-kiran")
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(m.folder.join(FILE)).unwrap()).unwrap();
        assert_eq!(saved["schema"], 4);
        assert_eq!(saved["names"], serde_json::json!({}));
        assert_eq!(saved["lines"], serde_json::json!({}));
        let ask = speakers::resolve_saved_transcript(&m.folder, raw);
        assert_eq!(
            ask,
            "[00:00:02.000] Meera (English): First\n\
             [00:00:05.000] Priya (English): Second\n\
             [00:00:02.200] Ravi (English): Third\n\
             [00:00:06.200] Kiran (English): Fourth\n"
        );
        super::super::restore_test_scoped_paths(prev);
    }

    #[test]
    fn partial_match_inside_one_second_bucket_under_mask_leaves_file_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        let table = JoinedRows {
            revision: "r1".into(),
            rows: vec![
                JoinedRow {
                    part_id: "100-1".into(),
                    raw: "s1".into(),
                    recorded: "Ana".into(),
                    ms: 2000,
                    second: 2,
                    index: 0,
                },
                JoinedRow {
                    part_id: "100-1".into(),
                    raw: "s1".into(),
                    recorded: "Ben".into(),
                    ms: 2500,
                    second: 2,
                    index: 1,
                },
            ],
        };
        let fps = scope_fps(&table);
        let s1 = SpeakerKey::Cluster("s1".into());
        let fp = &fps[&("100-1".into(), s1)];
        let json = serde_json::json!({
            "schema": 4,
            "names": {},
            "lines": {},
            "scopes": [{
                "part_id": "100-1",
                "speaker": {"kind": "cluster", "value": "s1"},
                "fingerprint": fp,
                "whole": {"kind": "named", "name": "Priya", "person": "person-priya"},
                "lines": {"2": {"kind": "recorded_mask"}}
            }]
        })
        .to_string();
        let path = folder.join(FILE);
        fs::write(&path, &json).unwrap();
        let before_bytes = fs::read(&path).unwrap();
        let before = Labels::read(folder).unwrap();
        let targeted = Target {
            scope: table.scope("100-1", 0),
            shown: "Ana".into(),
            raw_speaker: Some("s1".into()),
            words: Words::of(""),
            diarization: Some(Diarization::of("")),
        };
        let untargeted = Target {
            scope: None,
            raw_speaker: None,
            ..targeted.clone()
        };
        for target in [&targeted, &untargeted] {
            for change in [
                Change::Everywhere("Meera".into()),
                Change::Lines(2..=2, "Meera".into()),
                Change::Reset,
                Change::ResetLines(2..=2),
            ] {
                let mut labels = before.clone();
                assert!(
                    labels
                        .apply_scoped_edit(&table, target, &change, None, "changed")
                        .is_err(),
                    "{change:?}"
                );
                assert_eq!(labels, before, "{change:?}");
            }
        }
        assert_eq!(fs::read(&path).unwrap(), before_bytes);
    }

    #[test]
    fn targeted_reset_on_unmasked_whole_entry_removes_person_link() {
        let first = "[00:00:02.000] s1 (English): First\n[00:00:05.000] s1 (English): Second\n";
        joined_pair_fixture(
            first,
            RIGHT,
            &[first.len(), first.len() + RIGHT.len()],
            |m| {
                let state = super::super::state_dir();
                let s1 = SpeakerKey::Cluster("s1".into());
                let left_t = line_target(m, 0).unwrap();
                change_target(
                    m,
                    &left_t,
                    Change::Everywhere("Priya".into()),
                    Some("person-priya"),
                )
                .unwrap();
                let m = reload_joined(&state, &m.id);
                let right_t = line_target(&m, 2).unwrap();
                change_target(
                    &m,
                    &right_t,
                    Change::Everywhere("Ravi".into()),
                    Some("person-ravi"),
                )
                .unwrap();
                let m = reload_joined(&state, &m.id);
                let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
                assert_eq!(who, ["Priya", "Priya", "Ravi"]);

                let right_reset = line_target(&m, 2).unwrap();
                change_target(&m, &right_reset, Change::Reset, None).unwrap();
                let m = reload_joined(&state, &m.id);
                let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
                assert_eq!(who, ["Priya", "Priya", "Them"]);
                let after_right = Labels::load(&m.folder);
                assert_eq!(after_right.person_scoped(None, "200-2", &s1), None);
                assert_eq!(after_right.person_scoped(Some(2), "200-2", &s1), None);
                assert!(!is_given(&m.folder, "Ravi"));
                assert!(
                    !bound_speakers(&m.folder)
                        .iter()
                        .any(|(_, p)| p == "person-ravi")
                );
                assert!(
                    Labels::read(&m.folder)
                        .unwrap()
                        .scopes
                        .iter()
                        .all(|r| r.part_id != "200-2")
                );

                let left_line = line_target(&m, 1).unwrap();
                change_target(
                    &m,
                    &left_line,
                    Change::Lines(5..=5, "Meera".into()),
                    Some("person-meera"),
                )
                .unwrap();
                let m = reload_joined(&state, &m.id);
                let left_reset = line_target(&m, 0).unwrap();
                change_target(&m, &left_reset, Change::Reset, None).unwrap();
                let m = reload_joined(&state, &m.id);
                let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
                assert_eq!(who, ["Them", "Meera", "Them"]);
                let after_left = Labels::load(&m.folder);
                assert_eq!(after_left.person_scoped(None, "100-1", &s1), None);
                assert_eq!(after_left.person_scoped(Some(2), "100-1", &s1), None);
                assert_eq!(
                    after_left.person_scoped(Some(5), "100-1", &s1).as_deref(),
                    Some("person-meera")
                );
                assert!(!is_given(&m.folder, "Priya"));
                assert!(is_given(&m.folder, "Meera"));
                let saved = Labels::read(&m.folder).unwrap();
                assert_eq!(saved.scopes.len(), 1);
                assert!(saved.scopes[0].whole.is_none());
                assert_eq!(saved.scopes[0].lines.len(), 1);
            },
        );
    }

    #[test]
    fn migrate_to_scopes_v2_unique_mask_and_unmigrated_mask_drops_whole() {
        let raw = "[00:00:02.000] s2 (English): First\n\
                   [00:00:05.000] s2 (English): Second\n\
                   [00:00:02.200] s3 (English): Third\n";
        let rec = "[00:00:02.000] Them (English): First\n\
                   [00:00:05.000] Them (English): Second\n\
                   [00:00:02.200] Them (English): Third\n";
        let mk_row = |part: &str, sp: &str, ms: u64, index: usize| JoinedRow {
            part_id: part.into(),
            raw: sp.into(),
            recorded: "Them".into(),
            ms,
            second: ms / 1000,
            index,
        };
        let table = JoinedRows {
            revision: "r1".into(),
            rows: vec![
                mk_row("100-1", "s2", 2000, 0),
                mk_row("100-1", "s2", 5000, 1),
                mk_row("200-2", "s3", 2200, 2),
            ],
        };
        let old_fps = cluster_fps(raw, rec);
        let new_fps = scope_fps(&table);
        let s2 = SpeakerKey::Cluster("s2".into());
        let s3 = SpeakerKey::Cluster("s3".into());
        let base_v2 =
            |words_fp: String, names: Fps, people: Fps, lines: BTreeMap<u64, Fps>| Labels {
                schema: 2,
                names,
                people,
                lines,
                words_fingerprint: Some(words_fp),
                diarization_fingerprint: Some(Diarization::of(raw).hex()),
                cluster_fingerprints: old_fps.clone(),
                ..Labels::default()
            };

        let mut unique = base_v2(
            Words::of(rec).hex(),
            Fps::from([("s2".into(), "Priya".into()), ("s3".into(), "Ravi".into())]),
            Fps::from([("s2".into(), "person-priya".into())]),
            BTreeMap::new(),
        );
        unique.migrate_to_scopes(raw, rec, &table);
        assert!(unique.names.is_empty());
        assert!(unique.people.is_empty());
        assert!(unique.cluster_fingerprints.is_empty());
        assert_eq!(unique.scopes.len(), 2);
        let left_rec = unique
            .scopes
            .iter()
            .find(|r| r.part_id == "100-1" && r.speaker == s2)
            .unwrap();
        assert_eq!(left_rec.fingerprint, new_fps[&("100-1".into(), s2.clone())]);
        assert_eq!(
            left_rec.whole,
            Some(Entry::Named {
                name: "Priya".into(),
                person: Some("person-priya".into()),
            })
        );
        assert!(left_rec.lines.is_empty());
        let right_rec = unique
            .scopes
            .iter()
            .find(|r| r.part_id == "200-2" && r.speaker == s3)
            .unwrap();
        assert_eq!(
            right_rec.whole,
            Some(Entry::Named {
                name: "Ravi".into(),
                person: None,
            })
        );

        let mut masked = base_v2(
            Words::of(rec).hex(),
            Fps::from([("s2".into(), "Priya".into())]),
            Fps::from([("s2".into(), "person-priya".into())]),
            BTreeMap::from([(2, Fps::from([("s2".into(), "Them".into())]))]),
        );
        masked.migrate_to_scopes(raw, rec, &table);
        assert_eq!(masked.scopes.len(), 1);
        assert_eq!(masked.scopes[0].lines.get(&2), Some(&Entry::RecordedMask));
        assert_eq!(masked.shown_scoped(2, "100-1", &s2, "Them"), "Them");
        assert_eq!(masked.person_scoped(Some(2), "100-1", &s2), None);
        assert_eq!(masked.shown_scoped(5, "100-1", &s2, "Them"), "Priya");
        assert_eq!(
            masked.person_scoped(Some(5), "100-1", &s2).as_deref(),
            Some("person-priya")
        );

        for (words_fp, sec) in [("stale".to_owned(), 2u64), (Words::of(rec).hex(), 9u64)] {
            let mut dropped = base_v2(
                words_fp,
                Fps::from([("s2".into(), "Priya".into()), ("s3".into(), "Ravi".into())]),
                Fps::from([("s2".into(), "person-priya".into())]),
                BTreeMap::from([(sec, Fps::from([("s2".into(), "Them".into())]))]),
            );
            dropped.migrate_to_scopes(raw, rec, &table);
            assert_eq!(dropped.scopes.len(), 1, "sec={sec}");
            assert_eq!(dropped.scopes[0].part_id, "200-2");
            assert_eq!(dropped.scopes[0].speaker, s3);
            assert_eq!(dropped.shown_scoped(2, "100-1", &s2, "Them"), "Them");
            assert_eq!(dropped.person_scoped(None, "100-1", &s2), None);
        }
    }

    #[test]
    fn reconcile_scopes_drops_mask_with_missing_bucket() {
        let mk_row = |part: &str, ms: u64, index: usize| JoinedRow {
            part_id: part.into(),
            raw: "s1".into(),
            recorded: "Them".into(),
            ms,
            second: ms / 1000,
            index,
        };
        let table = JoinedRows {
            revision: "r1".into(),
            rows: vec![mk_row("100-1", 2000, 0), mk_row("200-2", 2200, 1)],
        };
        let fps = scope_fps(&table);
        let s1 = SpeakerKey::Cluster("s1".into());
        let left_fp = fps[&("100-1".into(), s1.clone())].clone();
        let right_fp = fps[&("200-2".into(), s1.clone())].clone();
        let mut labels = Labels {
            schema: SCHEMA_SCOPED,
            scopes: vec![
                ScopedRecord {
                    part_id: "100-1".into(),
                    speaker: s1.clone(),
                    fingerprint: left_fp.clone(),
                    whole: Some(Entry::Named {
                        name: "Priya".into(),
                        person: Some("person-priya".into()),
                    }),
                    lines: BTreeMap::from([
                        (
                            2,
                            Entry::Named {
                                name: "Meera".into(),
                                person: Some("person-meera".into()),
                            },
                        ),
                        (9, Entry::RecordedMask),
                    ]),
                },
                ScopedRecord {
                    part_id: "200-2".into(),
                    speaker: s1.clone(),
                    fingerprint: right_fp,
                    whole: Some(Entry::Named {
                        name: "Ravi".into(),
                        person: Some("person-ravi".into()),
                    }),
                    lines: BTreeMap::new(),
                },
            ],
            ..Labels::default()
        };
        labels.reconcile_scopes(&table, true);
        assert_eq!(labels.scopes.len(), 2);
        let left_rec = labels.scopes.iter().find(|r| r.part_id == "100-1").unwrap();
        assert!(left_rec.whole.is_none());
        assert!(!left_rec.lines.contains_key(&9));
        assert_eq!(
            left_rec.lines.get(&2),
            Some(&Entry::Named {
                name: "Meera".into(),
                person: Some("person-meera".into()),
            })
        );
        let right_rec = labels.scopes.iter().find(|r| r.part_id == "200-2").unwrap();
        assert_eq!(
            right_rec.whole,
            Some(Entry::Named {
                name: "Ravi".into(),
                person: Some("person-ravi".into()),
            })
        );

        let mut mask_only = Labels {
            schema: SCHEMA_SCOPED,
            scopes: vec![ScopedRecord {
                part_id: "100-1".into(),
                speaker: s1,
                fingerprint: left_fp,
                whole: Some(Entry::Named {
                    name: "Priya".into(),
                    person: Some("person-priya".into()),
                }),
                lines: BTreeMap::from([(9, Entry::RecordedMask)]),
            }],
            ..Labels::default()
        };
        mask_only.reconcile_scopes(&table, true);
        assert!(mask_only.scopes.is_empty());
    }

    #[test]
    fn joined_append_retire_and_retranscribe_keep_or_drop_names() {
        use crate::core::meeting_parts::{Meeting as Joined, Part, Phase};
        let p1 = "[00:00:02.000] s1 (English): First\n[00:00:05.000] s1 (English): Second\n";
        let p2 = "[00:00:02.200] s1 (English): Third\n[00:00:06.200] s2 (English): Fourth\n";
        let p3 = "[00:00:08.000] s1 (English): Fifth\n";
        joined_pair_fixture(p1, p2, &[p1.len(), p1.len() + p2.len()], |m| {
            let state = super::super::state_dir();
            let raw = format!("{p1}{p2}");
            let s1 = SpeakerKey::Cluster("s1".into());
            let s2 = SpeakerKey::Cluster("s2".into());

            let t0 = line_target(m, 0).unwrap();
            change_target(
                m,
                &t0,
                Change::Everywhere("Priya".into()),
                Some("person-priya"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let t0_line = line_target(&m, 0).unwrap();
            change_target(
                &m,
                &t0_line,
                Change::Lines(2..=2, "Meera".into()),
                Some("person-meera"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let t2 = line_target(&m, 2).unwrap();
            change_target(
                &m,
                &t2,
                Change::Everywhere("Ravi".into()),
                Some("person-ravi"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let t3 = line_target(&m, 3).unwrap();
            change_target(
                &m,
                &t3,
                Change::Everywhere("Kiran".into()),
                Some("person-kiran"),
            )
            .unwrap();
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Meera", "Priya", "Ravi", "Kiran"]);

            let record_path = state.join("local/meeting-parts/100-1.json");
            let mut session: Joined =
                serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
            session.pending_start_ms = Some(300);
            save(record_path.clone(), &serde_json::to_vec(&session).unwrap());
            let before_retire = fs::read(m.folder.join(FILE)).unwrap();
            let retired = meeting_parts::retire_start(&state, &m.id, 300, None)
                .unwrap()
                .unwrap();
            assert_eq!(retired.pending_start_ms, None);
            assert_eq!(retired.parts.len(), 2);
            assert_eq!(fs::read(m.folder.join(FILE)).unwrap(), before_retire);
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Meera", "Priya", "Ravi", "Kiran"]);

            let kept_same =
                Labels::without_lines(&m.folder, Some(&(raw.clone(), raw.clone())), |k| k == "s1")
                    .unwrap()
                    .unwrap();
            let parsed_same: Labels = serde_json::from_slice(&kept_same).unwrap();
            assert_eq!(parsed_same.scopes.len(), 2);
            assert_eq!(parsed_same.shown_scoped(2, "100-1", &s1, "Them"), "Priya");
            assert_eq!(
                parsed_same.person_scoped(Some(2), "100-1", &s1).as_deref(),
                Some("person-priya")
            );
            assert_eq!(parsed_same.shown_scoped(2, "200-2", &s1, "Them"), "Ravi");
            assert!(
                parsed_same
                    .scopes
                    .iter()
                    .all(|r| r.lines.is_empty() && r.speaker == s1)
            );
            let changed = raw.replace("First", "Replaced");
            assert!(
                Labels::without_lines(&m.folder, Some(&(changed.clone(), changed)), |_| true)
                    .unwrap()
                    .is_none()
            );

            let t2_mask = line_target(&m, 2).unwrap();
            change_target(&m, &t2_mask, Change::ResetLines(2..=2), None).unwrap();
            let m = reload_joined(&state, &m.id);
            let kept_masked = Labels::without_lines(&m.folder, Some(&(raw.clone(), raw)), |_| true)
                .unwrap()
                .unwrap();
            let parsed_masked: Labels = serde_json::from_slice(&kept_masked).unwrap();
            assert_eq!(parsed_masked.scopes.len(), 2);
            assert!(
                parsed_masked
                    .scopes
                    .iter()
                    .all(|r| !(r.part_id == "200-2" && r.speaker == s1))
            );
            assert_eq!(parsed_masked.shown_scoped(2, "100-1", &s1, "Them"), "Priya");
            assert_eq!(parsed_masked.shown_scoped(6, "200-2", &s2, "Them"), "Kiran");

            let raw3 = format!("{p1}{p2}{p3}");
            let mut appended = retired;
            appended.parts.push(Part {
                id: "300-3".into(),
                started_ms: 4400,
                duration_ms: 4000,
            });
            appended.phase = Phase::Ended;
            appended.requested_parts = 3;
            save(record_path, &serde_json::to_vec(&appended).unwrap());
            save(m.folder.join("english-transcript.md"), raw3.as_bytes());
            pin_parts_fixture(
                &state,
                &m.id,
                &raw3,
                &[m.id.as_str(), "200-2", "300-3"],
                &[p1.len(), p1.len() + p2.len(), raw3.len()],
            );
            let m = reload_joined(&state, &m.id);
            let who: Vec<_> = m.lines.iter().map(|l| l.who.as_str()).collect();
            assert_eq!(who, ["Priya", "Priya", "Them", "Kiran", "Them"]);
            let after_append = Labels::load(&m.folder);
            assert_eq!(
                after_append.person_scoped(Some(2), "100-1", &s1).as_deref(),
                Some("person-priya")
            );
            assert_eq!(after_append.person_scoped(Some(2), "200-2", &s1), None);
            assert_eq!(
                after_append.person_scoped(Some(6), "200-2", &s2).as_deref(),
                Some("person-kiran")
            );
            assert_eq!(after_append.person_scoped(Some(8), "300-3", &s1), None);
        });
    }

    #[test]
    fn schema_4_refuses_foreign_or_unverifiable_meeting_uuid() {
        let right = RIGHT.replace("s1", "s2");
        joined_pair_fixture(LEFT, &right, &[LEFT.len(), LEFT.len() + right.len()], |m| {
            let st = super::super::state_dir();
            let folder = &m.folder;
            let raw = format!("{LEFT}{right}");
            let table = displayed_rows(m).unwrap();
            let fps = scope_fps(&table);
            let left_fp = &fps[&("100-1".into(), SpeakerKey::Cluster("s1".into()))];
            let device = "0000000000000000000000000000000a";
            let own_uuid = meetings_domain::ids::meeting_id(device, &m.id)
                .unwrap()
                .to_string();
            let other_uuid = meetings_domain::ids::meeting_id(device, "999-9")
                .unwrap()
                .to_string();
            let with_uuid = |uuid: &str| {
                serde_json::json!({
                    "schema": 4,
                    "names": {},
                    "lines": {},
                    "meeting_uuid": uuid,
                    "words_fingerprint": Words::of(&raw).hex(),
                    "diarization_fingerprint": Diarization::of(&raw).hex(),
                    "scopes": [{
                        "part_id": "100-1",
                        "speaker": {"kind": "cluster", "value": "s1"},
                        "fingerprint": left_fp,
                        "whole": {"kind": "named", "name": "Priya", "person": "person-priya"}
                    }]
                })
                .to_string()
            };
            let foreign = with_uuid(&other_uuid);
            fs::write(folder.join(FILE), &foreign).unwrap();
            let device_path = st.join("device.json");
            save(
                device_path.clone(),
                serde_json::json!({"id": device, "name": "Owner"})
                    .to_string()
                    .as_bytes(),
            );
            assert!(Labels::load(folder).is_empty());
            assert_eq!(Labels::load(folder).render(raw.clone()), raw);
            let target = line_target(m, 0).unwrap();
            assert!(change_target(m, &target, Change::Everywhere("Alex".into()), None).is_err());
            assert!(
                !Labels::read(folder)
                    .unwrap()
                    .matches_meeting(Some(&own_uuid))
            );
            assert!(
                SuggestionView::new(m, raw.clone())
                    .unwrap()
                    .bound()
                    .is_empty()
            );
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), foreign);

            let own = with_uuid(&own_uuid);
            fs::write(folder.join(FILE), &own).unwrap();
            assert_eq!(
                Labels::load(folder).shown_scoped(
                    2,
                    "100-1",
                    &SpeakerKey::Cluster("s1".into()),
                    "Them"
                ),
                "Priya"
            );
            assert!(
                Labels::read(folder)
                    .unwrap()
                    .matches_meeting(Some(&own_uuid))
            );
            assert_eq!(
                SuggestionView::new(m, raw.clone()).unwrap().bound().len(),
                1
            );

            fs::remove_file(&device_path).unwrap();
            assert!(Labels::load(folder).is_empty());
            assert!(!Labels::read(folder).unwrap().matches_meeting(None));
            assert!(SuggestionView::new(m, raw).unwrap().bound().is_empty());
            assert_eq!(fs::read_to_string(folder.join(FILE)).unwrap(), own);
        });
    }
}
