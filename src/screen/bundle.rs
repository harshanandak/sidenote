use super::{Clip, Kind};
use crate::core::annotations::{self, Capture};
use std::{io, path::Path};

pub(super) const VIDEO: &str = "recording.mp4";
pub(super) const BUNDLE: &str = "clip.hexannotation";

pub(super) fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

pub(super) fn validate_id(id: &str) -> io::Result<()> {
    require(
        id.starts_with("sn-")
            && (4..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
    )
}

pub(super) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::core::store_io::publish(path, bytes)
}

pub(super) fn read(folder: &Path, id: &str) -> io::Result<Capture> {
    validate_id(id)?;
    let capture = annotations::read_own_capture(folder).map_err(|e| io::Error::from(e.kind()))?;
    let video = folder.join(VIDEO);
    require(
        capture.data.id == id
            && capture.video_path().as_ref() == Some(&video)
            && capture.data.duration_ms > 0,
    )?;
    annotations::check_video(&video)?;
    require(crate::core::file_reads::nofollow(&video)?.metadata()?.len() > 0)?;
    Ok(capture)
}

/// Finalized is the worker's assertion that the streams have been closed and checked.
pub(super) fn finish(folder: &Path, clip: &Clip, created: i64, kind: Kind) -> io::Result<()> {
    validate_id(&clip.capture_id)?;
    require(
        clip.video == folder.join(VIDEO)
            && clip.duration_ms > 0
            && created >= 0
            && clip.pictures.is_empty()
            && clip.comments.is_empty()
            && clip.marks.is_empty(),
    )?;
    annotations::check_video(&clip.video)?;
    require(clip.video.metadata()?.len() > 0)?;
    let mode = match kind {
        Kind::Display => "display",
        Kind::Window => "window",
        Kind::Area(_) => "area",
    };
    let manifest = serde_json::json!({"formatVersion":1, "annotation":{
        "id":clip.capture_id, "createdAtMs":created, "durationMs":clip.duration_ms,
        "target":{"mode":mode}, "video":VIDEO, "marks":[], "keyframes":[], "comments":[]
    }});
    write_new(
        &folder.join("annotation.json"),
        &serde_json::to_vec(&manifest)?,
    )?;
    let saved = read(folder, &clip.capture_id)?;
    require(saved.data.duration_ms == clip.duration_ms && saved.data.created_at_ms == created)
}

#[cfg(test)]
pub(super) fn fixture(folder: &Path) -> Clip {
    let video = folder.join(VIDEO);
    write_new(&video, b"synthetic mp4").unwrap();
    Clip {
        capture_id: "sn-example".into(),
        video,
        duration_ms: 65000,
        pictures: vec![],
        marks: vec![],
        comments: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn metadata_publication_never_replaces_existing_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("destination.json");
        write_new(&path, b"first").unwrap();
        assert!(write_new(&path, b"second").is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"first");
    }

    #[test]
    fn reader_contract() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(BUNDLE);
        fs::create_dir(&folder).unwrap();
        let clip = fixture(&folder);
        finish(&folder, &clip, 1800000000000, Kind::Window).unwrap();
        let c = read(&folder, &clip.capture_id).unwrap();
        assert!(c.data.keyframes.is_empty() && c.data.marks.is_empty());
        assert_eq!(c.video_path(), Some(clip.video.clone()));
        assert!(finish(&folder, &clip, 0, Kind::Display).is_err());
        let path = folder.join("annotation.json");
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        v["annotation"]["marks"] =
            serde_json::json!([{"t0":10000,"t1":12000,"boxNorm":[0.2,0.3,0.4,0.5]}]);
        v["annotation"]["keyframes"] = serde_json::json!([{"t":10000,"index":1}]);
        fs::write(&path, v.to_string()).unwrap();
        let c = read(&folder, &clip.capture_id).unwrap();
        assert_eq!(c.data.keyframes[0].t, 10.0);
        let mark = &c.data.marks[0];
        assert_eq!((mark.t0, mark.t1), (10.0, 12.0));
        for (a, b) in mark.box_norm.unwrap().into_iter().zip([0.2, 0.3, 0.2, 0.2]) {
            assert!((a - b).abs() < 1e-6);
        }
        v["annotation"]["video"] = "../outside.mp4".into();
        fs::write(&path, v.to_string()).unwrap();
        assert!(read(&folder, &clip.capture_id).is_err());
        fs::write(&path, b"{").unwrap();
        assert!(read(&folder, &clip.capture_id).is_err());
    }
}
