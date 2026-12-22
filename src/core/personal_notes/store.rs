use super::{
    Block, CodecError, PERSONAL_NOTE_MAX_BYTES, PersonalNote, PersonalNoteId, decode, encode,
};
use crate::core::{device, file_reads, store_io};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 8_000;

pub struct PersonalNotesStore {
    root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct StoredNote {
    pub note: PersonalNote,
    bytes: Vec<u8>,
}

impl StoredNote {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub notes: Vec<Summary>,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub id: PersonalNoteId,
    pub title: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub file_name: String,
    pub reason: String,
}

#[derive(Debug)]
pub enum StoreError {
    Conflict,
    Uncertain(io::Error),
    Codec(CodecError),
    Io(io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => f.write_str("personal note changed since it was loaded"),
            Self::Uncertain(error) => {
                write!(f, "personal note save durability is uncertain: {error}")
            }
            Self::Codec(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Conflict => None,
            Self::Uncertain(error) | Self::Io(error) => Some(error),
            Self::Codec(error) => Some(error),
        }
    }
}

impl From<CodecError> for StoreError {
    fn from(error: CodecError) -> Self {
        Self::Codec(error)
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

impl PersonalNotesStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn list(&self) -> Result<Listing> {
        let folder = self.notes_dir();
        Ok(list_entries(&folder, scan_entries(&folder)?))
    }

    pub fn load(&self, id: &PersonalNoteId) -> Result<StoredNote> {
        let bytes = file_reads::read_fresh(&self.note_path(id), PERSONAL_NOTE_MAX_BYTES as u64)?;
        let note = decode(bytes.as_ref())?;
        if &note.id != id {
            return Err(CodecError::InvalidId.into());
        }
        Ok(StoredNote {
            note,
            bytes: bytes.as_ref().to_vec(),
        })
    }

    pub fn create(&self, title: &str, blocks: &[Block]) -> Result<StoredNote> {
        self.create_with_publish(title, blocks, store_io::publish)
    }

    fn create_with_publish(
        &self,
        title: &str,
        blocks: &[Block],
        mut publish: impl FnMut(&Path, &[u8]) -> io::Result<()>,
    ) -> Result<StoredNote> {
        let _lock = store_io::lock(&self.lock_path())?;
        if scan_entries(&self.notes_dir())?.len() >= MAX_ENTRIES {
            return Err(store_invalid("too many personal notes"));
        }
        let title = title.to_owned();
        for _ in 0..8 {
            let id = random_note_id()?;
            let path = self.note_path(&id);
            let deleted = self.notes_dir().join(format!("{}.deleted.json", id.uuid()));
            if occupied(&path)? || occupied(&deleted)? {
                continue;
            }
            let now = now_ms();
            let note = PersonalNote {
                version: 1,
                id,
                title: title.clone(),
                created_at_ms: now,
                updated_at_ms: now,
                revision: 1,
                blocks: blocks.to_owned(),
            };
            let bytes = encode(&note)?;
            match publish(&path, &bytes) {
                Ok(()) => return Ok(StoredNote { note, bytes }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return match file_reads::read_fresh(&path, PERSONAL_NOTE_MAX_BYTES as u64) {
                        Err(read_error) if read_error.kind() == io::ErrorKind::NotFound => {
                            Err(error.into())
                        }
                        Ok(_) | Err(_) => Err(StoreError::Uncertain(error)),
                    };
                }
            }
        }
        Err(store_invalid("could not allocate a personal note id"))
    }

    pub fn save(&self, loaded: &StoredNote, note: &PersonalNote) -> Result<StoredNote> {
        self.save_with_check(loaded, note, |_| Ok(()))
    }

    fn save_with_check(
        &self,
        loaded: &StoredNote,
        note: &PersonalNote,
        check: impl FnMut(store_io::WriteStage) -> io::Result<()>,
    ) -> Result<StoredNote> {
        let mut note = note.clone();
        let base = decode(loaded.bytes())?;
        if note.id != base.id {
            return Err(CodecError::InvalidId.into());
        }
        if note.created_at_ms != base.created_at_ms {
            return Err(store_invalid("personal note creation time cannot change"));
        }
        let path = self.note_path(&base.id);
        let _lock = store_io::lock(&self.lock_path())?;
        let fresh = match file_reads::read_fresh(&path, PERSONAL_NOTE_MAX_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                return Err(StoreError::Conflict);
            }
            Err(error) => return Err(error.into()),
        };
        if fresh.as_ref() != loaded.bytes() {
            return Err(StoreError::Conflict);
        }
        let current = decode(fresh.as_ref())?;
        if current.id != base.id || current.revision != base.revision {
            return Err(StoreError::Conflict);
        }
        note.revision = base
            .revision
            .checked_add(1)
            .ok_or_else(|| store_invalid("personal note revision overflow"))?;
        note.updated_at_ms = now_ms();
        let bytes = encode(&note)?;
        if let Err(error) = store_io::atomic_write_checked(&path, &bytes, check) {
            let unchanged = file_reads::read_fresh(&path, PERSONAL_NOTE_MAX_BYTES as u64)
                .is_ok_and(|current| current.as_ref() == loaded.bytes());
            if unchanged {
                return Err(error.into());
            }
            return Err(StoreError::Uncertain(error));
        }
        Ok(StoredNote { note, bytes })
    }

    fn notes_dir(&self) -> PathBuf {
        self.root.join("local").join("personal-notes")
    }

    fn lock_path(&self) -> PathBuf {
        self.root.join("local").join("personal-notes.lock")
    }

    fn note_path(&self, id: &PersonalNoteId) -> PathBuf {
        self.notes_dir().join(id.file_name())
    }
}

fn scan_entries(folder: &Path) -> io::Result<Vec<fs::DirEntry>> {
    store_io::reject_reparse(folder)?;
    let metadata = match fs::symlink_metadata(folder) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() || crate::platform::linked(&metadata) {
        return Err(store_io::invalid("unsafe personal notes folder"));
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(folder)? {
        if out.len() >= file_reads::ENTRIES_MAX {
            return Err(store_io::invalid(
                "personal notes folder entry limit exceeded",
            ));
        }
        out.push(entry?);
    }
    out.sort_by_key(|entry| entry.file_name());
    Ok(out)
}

fn list_entries(folder: &Path, entries: Vec<fs::DirEntry>) -> Listing {
    let mut listing = Listing::default();
    for entry in entries {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.ends_with(".deleted.json") || file_name.ends_with(".tmp") {
            continue;
        }
        match summary(folder, &entry) {
            Ok(Some(note)) => listing.notes.push(note),
            Ok(None) => continue,
            Err(reason) => listing.problems.push(Problem { file_name, reason }),
        }
    }
    listing
}

fn summary(folder: &Path, entry: &fs::DirEntry) -> std::result::Result<Option<Summary>, String> {
    let raw_name = entry.file_name();
    let Some(name) = raw_name.to_str() else {
        return Err("file name is not valid Unicode".into());
    };
    let metadata = match fs::symlink_metadata(entry.path()) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if crate::platform::linked(&metadata) {
        return Err("linked files are not personal notes".into());
    }
    if !metadata.is_file() {
        return Err("not a regular file".into());
    }
    let Some(uuid) = name.strip_suffix(".json") else {
        return Err("not a personal note JSON file".into());
    };
    let id: PersonalNoteId = format!("personal:{uuid}")
        .parse()
        .map_err(|error: CodecError| error.to_string())?;
    if metadata.len() > PERSONAL_NOTE_MAX_BYTES as u64 {
        return Err(CodecError::TooLarge.to_string());
    }
    let bytes = match file_reads::read_fresh(
        &folder.join(id.file_name()),
        PERSONAL_NOTE_MAX_BYTES as u64,
    ) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let note = decode(bytes.as_ref()).map_err(|error| error.to_string())?;
    if note.id != id {
        return Err("file name does not match the note id".into());
    }
    Ok(Some(Summary {
        id: note.id,
        title: note.title,
        created_at_ms: note.created_at_ms,
        updated_at_ms: note.updated_at_ms,
        revision: note.revision,
    }))
}

fn occupied(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn random_note_id() -> Result<PersonalNoteId> {
    let mut hex = device::random_id()?;
    let variant = (u8::from_str_radix(&hex[16..17], 16).unwrap_or(0) & 0x3) | 0x8;
    hex.replace_range(12..13, "4");
    hex.replace_range(16..17, &format!("{variant:x}"));
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    format!("personal:{uuid}")
        .parse()
        .map_err(StoreError::Codec)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn store_invalid(message: &str) -> StoreError {
    store_io::invalid(message).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::personal_notes::BlockKind;
    use std::thread;

    fn text_block(text: &str) -> Block {
        Block {
            id: "b1".into(),
            kind: BlockKind::Text { text: text.into() },
        }
    }

    fn set_text(note: &mut PersonalNote, text: &str) {
        note.blocks[0].kind = BlockKind::Text { text: text.into() };
    }

    fn note_path(root: &tempfile::TempDir, id: &PersonalNoteId) -> PathBuf {
        root.path()
            .join("local")
            .join("personal-notes")
            .join(id.file_name())
    }

    fn write_raw(root: &tempfile::TempDir, uuid: &str, bytes: &[u8]) -> PathBuf {
        let path = root
            .path()
            .join("local")
            .join("personal-notes")
            .join(format!("{uuid}.json"));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn create_load_save_and_reopen_increment_revision_once_per_save() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        assert_eq!(store.list().unwrap(), Listing::default());
        let created = store.create("first", &[text_block("one")]).unwrap();
        assert_eq!(created.note.revision, 1);
        assert!(note_path(&root, &created.note.id).is_file());

        let loaded = store.load(&created.note.id).unwrap();
        assert_eq!(loaded.note, created.note);
        assert_eq!(loaded.bytes(), created.bytes());
        let mut edited = loaded.note.clone();
        edited.title = "renamed".into();
        let saved = store.save(&loaded, &edited).unwrap();
        assert_eq!(saved.note.revision, 2);
        assert_eq!(saved.note.id, created.note.id);
        assert_eq!(saved.note.created_at_ms, created.note.created_at_ms);
        assert!(saved.note.updated_at_ms >= created.note.updated_at_ms);

        let reopened = store.load(&created.note.id).unwrap();
        assert_eq!(reopened.note, saved.note);
        assert_eq!(reopened.bytes(), saved.bytes());
        let mut again = reopened.note.clone();
        again.title = "third".into();
        assert_eq!(store.save(&reopened, &again).unwrap().note.revision, 3);
    }

    #[test]
    fn a_second_save_from_the_same_bytes_conflicts_without_changing_the_winner() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut winning = loaded.note.clone();
        set_text(&mut winning, "winner");
        let winner = store.save(&loaded, &winning).unwrap();
        let mut losing = loaded.note.clone();
        set_text(&mut losing, "loser");

        assert!(matches!(
            store.save(&loaded, &losing),
            Err(StoreError::Conflict)
        ));
        let reopened = store.load(&created.note.id).unwrap();
        assert_eq!(reopened.note, winner.note);
        assert_eq!(reopened.bytes(), winner.bytes());
    }

    #[test]
    fn save_rejects_changed_identity_or_creation_time_without_touching_the_file() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut changed_id = loaded.note.clone();
        changed_id.id = "personal:11111111-1111-4111-8111-111111111111"
            .parse()
            .unwrap();
        assert!(matches!(
            store.save(&loaded, &changed_id),
            Err(StoreError::Codec(CodecError::InvalidId))
        ));
        let mut changed_created = loaded.note.clone();
        changed_created.created_at_ms += 1;
        assert!(store.save(&loaded, &changed_created).is_err());
        assert_eq!(
            store.load(&created.note.id).unwrap().bytes(),
            loaded.bytes()
        );
    }

    #[test]
    fn threaded_saves_from_the_same_bytes_have_exactly_one_winner() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let outcomes = thread::scope(|scope| {
            let first = scope.spawn(|| {
                let mut note = loaded.note.clone();
                set_text(&mut note, "first writer");
                store.save(&loaded, &note)
            });
            let second = scope.spawn(|| {
                let mut note = loaded.note.clone();
                set_text(&mut note, "second writer");
                store.save(&loaded, &note)
            });
            [first.join().unwrap(), second.join().unwrap()]
        });

        let winners: Vec<_> = outcomes
            .iter()
            .filter_map(|result| result.as_ref().ok())
            .collect();
        let conflicts = outcomes
            .iter()
            .filter(|result| matches!(result, Err(StoreError::Conflict)))
            .count();
        assert_eq!((winners.len(), conflicts), (1, 1));
        let reopened = store.load(&created.note.id).unwrap();
        assert_eq!(reopened.note.blocks[0].kind, winners[0].note.blocks[0].kind);
        assert_eq!(reopened.bytes(), winners[0].bytes());
    }

    #[test]
    fn an_external_change_with_the_same_revision_conflicts_and_is_preserved() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut outside = loaded.note.clone();
        outside.title = "outside".into();
        let outside_bytes = encode(&outside).unwrap();
        fs::write(note_path(&root, &created.note.id), &outside_bytes).unwrap();
        let mut edit = loaded.note.clone();
        set_text(&mut edit, "inside");

        assert!(matches!(
            store.save(&loaded, &edit),
            Err(StoreError::Conflict)
        ));
        assert_eq!(
            fs::read(note_path(&root, &created.note.id)).unwrap(),
            outside_bytes
        );
    }

    #[test]
    fn a_removed_note_conflicts_and_is_not_recreated() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let path = note_path(&root, &created.note.id);
        fs::remove_file(&path).unwrap();
        let mut edit = loaded.note.clone();
        set_text(&mut edit, "inside");

        assert!(matches!(
            store.save(&loaded, &edit),
            Err(StoreError::Conflict)
        ));
        assert!(!path.exists());
    }

    #[test]
    fn bad_files_are_reported_without_hiding_or_changing_other_notes() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("good", &[text_block("start")]).unwrap();
        let damaged_uuid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let wrong_file_uuid = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let newer_uuid = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let extra_uuid = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        let directory_uuid = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
        let damaged = write_raw(&root, damaged_uuid, b"{");
        let mut wrong = created.note.clone();
        wrong.id = "personal:ffffffff-ffff-4fff-8fff-ffffffffffff"
            .parse()
            .unwrap();
        let wrong_bytes = encode(&wrong).unwrap();
        let wrong_path = write_raw(&root, wrong_file_uuid, &wrong_bytes);
        let newer_bytes = serde_json::json!({
            "version": 2,
            "id": "personal:cccccccc-cccc-4ccc-8ccc-cccccccccccc",
            "title": "future",
            "created_at_ms": 1,
            "updated_at_ms": 1,
            "revision": 1,
            "blocks": [{"id": "b", "kind": "future", "mystery": true}]
        })
        .to_string()
        .into_bytes();
        let newer = write_raw(&root, newer_uuid, &newer_bytes);
        let mut extra_value = serde_json::to_value(&created.note).unwrap();
        let extra_object = extra_value.as_object_mut().unwrap();
        extra_object.insert(
            "id".into(),
            "personal:dddddddd-dddd-4ddd-8ddd-dddddddddddd".into(),
        );
        extra_object.insert("mystery".into(), true.into());
        let extra_bytes = serde_json::to_vec(&extra_value).unwrap();
        let extra = write_raw(&root, extra_uuid, &extra_bytes);
        let directory = root
            .path()
            .join("local")
            .join("personal-notes")
            .join(format!("{directory_uuid}.json"));
        fs::create_dir(&directory).unwrap();
        fs::write(
            root.path()
                .join("local")
                .join("personal-notes")
                .join("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa.deleted.json"),
            b"broken but deleted",
        )
        .unwrap();
        fs::write(
            root.path()
                .join("local")
                .join("personal-notes")
                .join(".aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa.json.0123.tmp"),
            b"temporary",
        )
        .unwrap();

        let listing = store.list().unwrap();
        assert_eq!(listing.notes.len(), 1);
        assert_eq!(listing.notes[0].id, created.note.id);
        assert_eq!(listing.problems.len(), 5);
        for (path, bytes) in [
            (&damaged, b"{".as_slice()),
            (&wrong_path, wrong_bytes.as_slice()),
            (&newer, newer_bytes.as_slice()),
            (&extra, extra_bytes.as_slice()),
        ] {
            assert_eq!(fs::read(path).unwrap().as_slice(), bytes);
        }
        for path in [&damaged, &wrong_path, &newer, &extra, &directory] {
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(
                listing
                    .problems
                    .iter()
                    .any(|problem| problem.file_name == name.as_ref()),
                "{name}"
            );
        }
        let reason = |name: &str| {
            listing
                .problems
                .iter()
                .find(|problem| problem.file_name.as_str() == name)
                .unwrap()
                .reason
                .clone()
        };
        assert!(
            reason(&format!("{newer_uuid}.json")).contains("unsupported personal note version 2")
        );
        assert!(reason(&format!("{extra_uuid}.json")).contains("would drop"));
        assert!(reason(&format!("{wrong_file_uuid}.json")).contains("does not match"));
        assert!(reason(&format!("{directory_uuid}.json")).contains("not a regular file"));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_note_name_is_reported_and_not_read() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("good", &[text_block("start")]).unwrap();
        let link_uuid = "99999999-9999-4999-8999-999999999999";
        let link = root
            .path()
            .join("local")
            .join("personal-notes")
            .join(format!("{link_uuid}.json"));
        std::os::unix::fs::symlink(note_path(&root, &created.note.id), &link).unwrap();

        let listing = store.list().unwrap();
        assert_eq!(listing.notes.len(), 1);
        let link_name = format!("{link_uuid}.json");
        let problem = listing
            .problems
            .iter()
            .find(|problem| problem.file_name.as_str() == link_name.as_str())
            .unwrap();
        assert!(problem.reason.contains("linked"));
    }

    #[test]
    fn a_folder_that_is_not_a_directory_is_an_error_not_an_empty_list() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("local")).unwrap();
        fs::write(
            root.path().join("local").join("personal-notes"),
            b"not a folder",
        )
        .unwrap();
        let store = PersonalNotesStore::new(root.path());
        assert!(store.list().is_err());
    }

    #[test]
    fn exactly_one_mebibyte_saves_and_one_byte_more_leaves_the_old_file() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut exact = loaded.note.clone();
        let missing = PERSONAL_NOTE_MAX_BYTES - encode(&exact).unwrap().len();
        exact.title.push_str(&"x".repeat(missing));
        assert_eq!(encode(&exact).unwrap().len(), PERSONAL_NOTE_MAX_BYTES);
        let saved = store.save(&loaded, &exact).unwrap();
        assert_eq!(saved.bytes().len(), PERSONAL_NOTE_MAX_BYTES);
        assert_eq!(
            fs::metadata(note_path(&root, &created.note.id))
                .unwrap()
                .len(),
            PERSONAL_NOTE_MAX_BYTES as u64
        );

        let mut too_large = saved.note.clone();
        too_large.title.push('x');
        assert!(matches!(
            store.save(&saved, &too_large),
            Err(StoreError::Codec(CodecError::TooLarge))
        ));
        assert_eq!(
            fs::read(note_path(&root, &created.note.id))
                .unwrap()
                .as_slice(),
            saved.bytes()
        );
    }

    #[test]
    fn a_failure_before_replacement_leaves_the_old_note_intact() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut edit = loaded.note.clone();
        set_text(&mut edit, "replacement");
        let result = store.save_with_check(&loaded, &edit, |stage| {
            if stage == store_io::WriteStage::Replace {
                Err(io::Error::other("fixture journal write failed"))
            } else {
                Ok(())
            }
        });

        let error = result.unwrap_err();
        assert!(matches!(
            error,
            StoreError::Io(ref error) if error.to_string() == "fixture journal write failed"
        ));
        assert_eq!(
            store.load(&created.note.id).unwrap().bytes(),
            loaded.bytes()
        );
    }

    #[test]
    fn a_failure_after_replacement_is_uncertain_and_does_not_hide_the_new_note() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("note", &[text_block("start")]).unwrap();
        let loaded = store.load(&created.note.id).unwrap();
        let mut edit = loaded.note.clone();
        set_text(&mut edit, "replacement");
        let result = store.save_with_check(&loaded, &edit, |stage| {
            if stage == store_io::WriteStage::Published {
                Err(io::Error::other("fixture parent sync failed"))
            } else {
                Ok(())
            }
        });

        assert!(matches!(result, Err(StoreError::Uncertain(_))));
        let reopened = store.load(&created.note.id).unwrap();
        assert_eq!(
            reopened.note.blocks[0].kind,
            BlockKind::Text {
                text: "replacement".into()
            }
        );
        assert_eq!(reopened.note.revision, 2);
    }

    #[test]
    fn create_failure_before_publish_returns_original_io_error() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let result = store.create_with_publish("note", &[text_block("start")], |_, _| {
            Err(io::Error::other("fixture pre-publish failed"))
        });

        let error = result.unwrap_err();
        assert!(matches!(
            error,
            StoreError::Io(ref error) if error.to_string() == "fixture pre-publish failed"
        ));
        assert_eq!(store.list().unwrap(), Listing::default());
    }

    #[test]
    fn create_failure_after_publish_is_uncertain_and_keeps_the_note() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let result = store.create_with_publish("note", &[text_block("start")], |path, bytes| {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, bytes)?;
            Err(io::Error::other("fixture parent sync failed"))
        });

        assert!(matches!(result, Err(StoreError::Uncertain(_))));
        let listing = store.list().unwrap();
        assert_eq!(listing.notes.len(), 1);
        assert!(listing.problems.is_empty());
        assert_eq!(listing.notes[0].title, "note");
        assert_eq!(listing.notes[0].revision, 1);
    }

    #[test]
    fn create_failure_with_unreadable_path_is_uncertain_and_keeps_the_path() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let result = store.create_with_publish("note", &[text_block("start")], |path, _| {
            fs::create_dir_all(path)?;
            Err(io::Error::other("fixture parent sync failed"))
        });

        assert!(matches!(result, Err(StoreError::Uncertain(_))));
        let listing = store.list().unwrap();
        assert!(listing.notes.is_empty());
        assert_eq!(listing.problems.len(), 1);
        assert!(listing.problems[0].reason.contains("not a regular file"));
    }

    #[test]
    fn list_skips_a_note_removed_between_scan_and_read() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        let created = store.create("gone", &[text_block("bye")]).unwrap();
        let folder = store.notes_dir();
        let entries = scan_entries(&folder).unwrap();
        assert_eq!(entries.len(), 1);
        fs::remove_file(note_path(&root, &created.note.id)).unwrap();

        assert_eq!(list_entries(&folder, entries), Listing::default());
    }

    #[test]
    fn duplicate_key_note_is_reported_cannot_load_and_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let store = PersonalNotesStore::new(root.path());
        fs::create_dir_all(store.notes_dir()).unwrap();
        let uuid = "12121212-3434-4567-89ab-123456789abc";
        let id: PersonalNoteId = format!("personal:{uuid}").parse().unwrap();
        let bytes = format!(
            r#"{{"version":1,"id":"{id}","title":"t","created_at_ms":1,"updated_at_ms":2,"revision":1,"blocks":[{{"id":"b1","kind":"text","text":"keep"}}],"blocks":[{{"id":"b1","kind":"text","text":"drop"}}]}}"#
        )
        .into_bytes();
        let path = write_raw(&root, uuid, &bytes);

        let listing = store.list().unwrap();
        assert!(listing.notes.is_empty());
        assert_eq!(listing.problems.len(), 1);
        assert_eq!(listing.problems[0].file_name, format!("{uuid}.json"));
        assert!(matches!(
            store.load(&id),
            Err(StoreError::Codec(CodecError::Json(_)))
        ));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}
