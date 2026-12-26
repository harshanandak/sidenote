use super::*;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

type Factory = fn() -> Result<Box<dyn Transcriber>, RecorderError>;
pub(super) const OWNER: &str = "sidenote_recorder";
const ATTEMPTS: &str = "sidenote_recovery_attempts";
const DAMAGED: &str = "sidenote_damaged_tracks";

pub fn recover(root: &Path, factory: Factory, log: fn(&str)) {
    let Ok(dirs) = fs::read_dir(root) else { return };
    for entry in dirs.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.path();
        if candidate(&dir).is_none() {
            continue;
        }
        let Ok(folder) = MeetingFolder::claim(dir) else {
            continue;
        };
        if let Some(manifest) = candidate(folder.path())
            && finish(&folder, manifest, factory).is_err()
        {
            log("built-in recorder: unfinished meeting recovery failed");
        }
    }
}

fn candidate(dir: &Path) -> Option<MeetingManifest> {
    let path = dir.join("manifest.json");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let m: MeetingManifest = serde_json::from_reader(File::open(path).ok()?).ok()?;
    let (time, pid) = m.id.split_once('-')?;
    if m.schema_version != SCHEMA_VERSION
        || !m.status.is_active()
        || dir.file_name()?.to_str()? != m.id
        || time != m.created_at_ms.to_string()
        || pid.parse::<u32>().ok()? == 0
        || m.system.file != "system.wav"
        || m.microphone.file != "microphone.wav"
        || m.extra.get(ATTEMPTS).is_some_and(|n| n.as_u64().is_none())
    {
        return None;
    }
    for name in ["active.lock", "system.wav", "microphone.wav"] {
        match dir.join(name).symlink_metadata() {
            Ok(meta) if meta.is_file() => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    match m.extra.get(OWNER) {
        Some(value) if value.as_bool() != Some(true) => return None,
        None => {
            let mic = inspect(&dir.join(&m.microphone.file)).ok()?;
            let system = inspect(&dir.join(&m.system.file)).ok()?;
            mic.or(system)?;
        }
        _ => {}
    }
    Some(m)
}

/// The tracks recovery could not read in `folder`, none without a readable manifest.
pub(super) fn damaged_tracks(folder: &Path) -> Vec<String> {
    File::open(folder.join("manifest.json"))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, serde_json::Value>(file).ok())
        .and_then(|manifest| serde_json::from_value(manifest[DAMAGED].clone()).ok())
        .unwrap_or_default()
}

fn inspect(path: &Path) -> io::Result<Option<u32>> {
    let mut file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut header = [0; 44];
    let len = file.metadata()?.len() & !1;
    if len < 44 {
        return Ok(None);
    }
    file.read_exact(&mut header)?;
    if &header[..4] != b"RIFF"
        || &header[8..40] != b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data"
        || len - 8 > u64::from(u32::MAX)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some((len - 44) as u32))
}

fn finish(folder: &MeetingFolder, mut m: MeetingManifest, factory: Factory) -> io::Result<()> {
    let dir = folder.path();
    let attempts = m
        .extra
        .get(ATTEMPTS)
        .and_then(|v| v.as_u64())
        .unwrap_or_default();
    for n in 0..2 {
        clean_scratch(&dir.join(format!(".sidenote-recovery-{n}")));
    }
    match dir.join("transcript.ndjson").symlink_metadata() {
        Ok(meta) if !meta.is_file() => return Err(io::ErrorKind::InvalidData.into()),
        Ok(meta) if meta.len() > 0 => {
            m.status = MeetingStatus::Complete;
            m.error = None;
            return folder.write_manifest(&m);
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut bytes = 0;
    let mut damaged = Vec::new();
    for track in [&m.microphone, &m.system] {
        let path = dir.join(&track.file);
        match inspect(&path) {
            Ok(Some(size)) => bytes = bytes.max(size),
            Ok(None) if !path.try_exists()? => (),
            Ok(None) => damaged.push(track.file.clone()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => damaged.push(track.file.clone()),
            Err(e) => return Err(e),
        }
    }
    if bytes < 32 {
        m.status = MeetingStatus::Interrupted;
        m.error = Some("Recording has too little audio or an unsupported WAV format.".into());
        return folder.write_manifest(&m);
    }
    let result = if attempts >= 2 {
        Err(io::Error::other("recovery attempts exhausted"))
    } else {
        m.extra.insert(ATTEMPTS.into(), (attempts + 1).into());
        if !damaged.is_empty() {
            m.extra.insert(DAMAGED.into(), serde_json::json!(damaged));
        }
        folder.write_manifest(&m)?;
        attempt(folder, &mut m, factory, attempts, &damaged)
    };
    if result.is_err() && attempts >= 1 {
        m.status = MeetingStatus::Interrupted;
        m.error = Some("Automatic transcription failed. Try transcribing again.".into());
        folder.write_manifest(&m)?;
    }
    result
}

fn clean_scratch(path: &Path) {
    let child = path.join("retranscribe");
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return;
    }
    if child.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        for name in [
            "manifest.json",
            "manifest.json.tmp",
            "active.lock",
            "transcript.rolling.ndjson",
            "transcription-backlog.tmp",
        ] {
            let _ = fs::remove_file(child.join(name));
        }
        let _ = fs::remove_dir(child);
    }
    let _ = fs::remove_dir(path);
}

fn attempt(
    folder: &MeetingFolder,
    m: &mut MeetingManifest,
    factory: Factory,
    attempts: u64,
    damaged: &[String],
) -> io::Result<()> {
    let dir = folder.path();
    let mut samples = 0;
    for track in [&mut m.system, &mut m.microphone] {
        let path = dir.join(&track.file);
        if damaged.contains(&track.file) {
            continue;
        }
        let Some(bytes) = inspect(&path)? else {
            continue;
        };
        let mut file = File::options().write(true).open(path)?;
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&(bytes + 36).to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&bytes.to_le_bytes())?;
        file.sync_all()?;
        track.samples = u64::from(bytes / 2);
        track.sample_rate = Some(ASR_SAMPLE_RATE);
        samples = samples.max(track.samples);
    }
    let duration = samples * 1000 / u64::from(ASR_SAMPLE_RATE);
    m.duration_ms = Some(duration);
    m.ended_at_ms = Some(m.created_at_ms.saturating_add(duration));
    m.status = MeetingStatus::Transcribing;
    folder.write_manifest(m)?;
    let scratch = dir.join(format!(".sidenote-recovery-{attempts}"));
    fs::create_dir(&scratch)?;
    let result = retranscribe::selected(
        dir,
        &scratch,
        LanguageHint::default(),
        Box::new(factory),
        &Arc::default(),
        |_, _| {},
        damaged,
    );
    clean_scratch(&scratch);
    let pass = result.map_err(io::Error::other)?;
    if pass.warnings.is_empty() {
        m.extra.remove("transcription_warnings");
    } else {
        m.extra.insert(
            "transcription_warnings".into(),
            serde_json::json!(pass.warnings),
        );
    }
    folder.write_manifest(m)?;
    folder.finalize_transcript(&pass.entries)?;
    m.status = MeetingStatus::Complete;
    m.error = None;
    folder.write_manifest(m)
}
