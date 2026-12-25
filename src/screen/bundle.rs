use super::{Clip, Comment, Kind, Mark, MarkId, Picture, Shape};
use crate::core::{
    annotations::{self, Capture},
    file_reads,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io,
    path::{Component, Path},
};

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

fn plain_name(name: &str) -> bool {
    let relative = Path::new(name);
    let mut parts = relative.components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) && !name.is_empty()
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn direct_file<'a>(folder: &Path, path: &'a Path) -> io::Result<(&'a str, u64)> {
    require(path.parent() == Some(folder))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidData)?;
    require(plain_name(name))?;
    file_reads::checked_metadata(path)?;
    let meta = file_reads::nofollow(path)?.metadata()?;
    require(file_reads::regular(&meta) && meta.len() > 0)?;
    Ok((name, meta.len()))
}

fn check_png(folder: &Path, path: &Path) -> io::Result<String> {
    let (name, len) = direct_file(folder, path)?;
    require(
        Path::new(name)
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
            && len <= annotations::IMAGE_MAX_BYTES,
    )?;
    Ok(name.to_owned())
}

fn check_audio(folder: &Path, path: &Path) -> io::Result<String> {
    let (name, _) = direct_file(folder, path)?;
    Ok(name.to_owned())
}

fn unit(v: f32) -> bool {
    v.is_finite() && (0.0..=1.0).contains(&v)
}

fn encode_mark(mark: &Mark, picture_count: usize) -> io::Result<Value> {
    require(mark.end_ms >= mark.start_ms)?;
    let keyframe = match mark.picture {
        Some(idx) => {
            require(idx < picture_count)?;
            Some(idx as u64 + 1)
        }
        None => None,
    };
    let (kind, box_norm, points) = match &mark.shape {
        Shape::Highlight(corners) => {
            require(corners.iter().copied().all(unit))?;
            ("highlight", *corners, None)
        }
        Shape::Ink(pts) => {
            require(!pts.is_empty() && pts.iter().flatten().copied().all(unit))?;
            let (mut x0, mut y0, mut x1, mut y1) = (1.0f32, 1.0f32, 0.0f32, 0.0f32);
            for &[x, y] in pts {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            ("ink", [x0, y0, x1, y1], Some(pts.as_slice()))
        }
        Shape::Pin(pt) => {
            require(unit(pt[0]) && unit(pt[1]))?;
            (
                "pin",
                [pt[0], pt[1], pt[0], pt[1]],
                Some(std::slice::from_ref(pt)),
            )
        }
    };
    let mut obj = json!({
        "id": mark.id.0,
        "t0": mark.start_ms,
        "t1": mark.end_ms,
        "kind": kind,
        "boxNorm": box_norm,
    });
    if let Some(pts) = points {
        obj["points"] = json!(pts);
    }
    if let Some(idx) = keyframe {
        obj["keyframeIndex"] = json!(idx);
        obj["frame"] = json!(idx);
    }
    Ok(obj)
}

fn read_unit(v: &Value) -> io::Result<f32> {
    let n = v.as_f64().ok_or(io::ErrorKind::InvalidData)? as f32;
    require(unit(n))?;
    Ok(n)
}

fn read_pair(v: &Value) -> io::Result<[f32; 2]> {
    let arr = v.as_array().ok_or(io::ErrorKind::InvalidData)?;
    require(arr.len() == 2)?;
    Ok([read_unit(&arr[0])?, read_unit(&arr[1])?])
}

fn decode_mark(v: &Value, picture_count: usize) -> io::Result<Mark> {
    let id = MarkId(
        v.get("id")
            .and_then(Value::as_u64)
            .ok_or(io::ErrorKind::InvalidData)?,
    );
    let start_ms = v
        .get("t0")
        .and_then(Value::as_u64)
        .ok_or(io::ErrorKind::InvalidData)?;
    let end_ms = v
        .get("t1")
        .and_then(Value::as_u64)
        .ok_or(io::ErrorKind::InvalidData)?;
    require(end_ms >= start_ms)?;
    let picture = match v.get("keyframeIndex").or_else(|| v.get("frame")) {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let idx = raw.as_u64().ok_or(io::ErrorKind::InvalidData)?;
            require(idx >= 1 && (idx as usize) <= picture_count)?;
            Some((idx - 1) as usize)
        }
    };
    let kind = v
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(io::ErrorKind::InvalidData)?;
    let shape = match kind {
        "highlight" => {
            let arr = v
                .get("boxNorm")
                .and_then(Value::as_array)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(arr.len() == 4)?;
            Shape::Highlight([
                read_unit(&arr[0])?,
                read_unit(&arr[1])?,
                read_unit(&arr[2])?,
                read_unit(&arr[3])?,
            ])
        }
        "ink" => {
            let arr = v
                .get("points")
                .and_then(Value::as_array)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(!arr.is_empty())?;
            let pts = arr.iter().map(read_pair).collect::<io::Result<Vec<_>>>()?;
            Shape::Ink(pts)
        }
        "pin" => {
            let arr = v
                .get("points")
                .and_then(Value::as_array)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(arr.len() == 1)?;
            Shape::Pin(read_pair(&arr[0])?)
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    Ok(Mark {
        id,
        start_ms,
        end_ms,
        shape,
        picture,
    })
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
    require(file_reads::nofollow(&video)?.metadata()?.len() > 0)?;
    Ok(capture)
}

pub(super) fn read_clip(folder: &Path, id: &str) -> io::Result<(Capture, Clip)> {
    let capture = read(folder, id)?;
    let bytes = file_reads::read(&folder.join("annotation.json"), file_reads::SUMMARY_MAX)?;
    let manifest: Value = serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    require(manifest.get("formatVersion").and_then(Value::as_u64) == Some(1))?;
    let ann = manifest
        .get("annotation")
        .ok_or(io::ErrorKind::InvalidData)?;

    let mut pictures = Vec::new();
    if let Some(frames) = ann.get("keyframes").and_then(Value::as_array) {
        for (i, frame) in frames.iter().enumerate() {
            let index = frame
                .get("index")
                .and_then(Value::as_u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(index == i as u64 + 1)?;
            let at_ms = frame
                .get("t")
                .and_then(Value::as_u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            let file = frame
                .get("file")
                .and_then(Value::as_str)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(plain_name(file))?;
            let png = folder.join(file);
            check_png(folder, &png)?;
            pictures.push(Picture { at_ms, png });
        }
    }

    let mut marks = Vec::new();
    let mut mark_ids = HashSet::new();
    if let Some(raw_marks) = ann.get("marks").and_then(Value::as_array) {
        for raw in raw_marks {
            let mark = decode_mark(raw, pictures.len())?;
            require(mark_ids.insert(mark.id.0))?;
            marks.push(mark);
        }
    }

    let mut comments = Vec::new();
    if let Some(raw_comments) = ann.get("comments").and_then(Value::as_array) {
        for raw in raw_comments {
            let mark = MarkId(
                raw.get("mark")
                    .and_then(Value::as_u64)
                    .ok_or(io::ErrorKind::InvalidData)?,
            );
            require(mark_ids.contains(&mark.0))?;
            let start_ms = raw
                .get("t0")
                .and_then(Value::as_u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            let end_ms = raw
                .get("t1")
                .and_then(Value::as_u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(end_ms >= start_ms)?;
            let file = raw
                .get("file")
                .and_then(Value::as_str)
                .ok_or(io::ErrorKind::InvalidData)?;
            require(plain_name(file))?;
            let audio = folder.join(file);
            check_audio(folder, &audio)?;
            comments.push(Comment {
                mark,
                start_ms,
                end_ms,
                audio,
            });
        }
    }

    let clip = Clip {
        capture_id: id.to_owned(),
        video: folder.join(VIDEO),
        duration_ms: capture.data.duration_ms,
        pictures,
        marks,
        comments,
    };
    Ok((capture, clip))
}

/// Finalized is the worker's assertion that the streams have been closed and checked.
pub(super) fn finish(folder: &Path, clip: &Clip, created: i64, kind: Kind) -> io::Result<()> {
    validate_id(&clip.capture_id)?;
    require(clip.video == folder.join(VIDEO) && clip.duration_ms > 0 && created >= 0)?;
    annotations::check_video(&clip.video)?;
    require(file_reads::nofollow(&clip.video)?.metadata()?.len() > 0)?;

    let mut keyframes = Vec::with_capacity(clip.pictures.len());
    for (i, pic) in clip.pictures.iter().enumerate() {
        let file = check_png(folder, &pic.png)?;
        keyframes.push(json!({"t": pic.at_ms, "index": i as u64 + 1, "file": file}));
    }

    let mut marks = Vec::with_capacity(clip.marks.len());
    let mut mark_ids = HashSet::with_capacity(clip.marks.len());
    for mark in &clip.marks {
        require(mark_ids.insert(mark.id.0))?;
        marks.push(encode_mark(mark, clip.pictures.len())?);
    }

    let mut comments = Vec::with_capacity(clip.comments.len());
    for comment in &clip.comments {
        require(comment.end_ms >= comment.start_ms && mark_ids.contains(&comment.mark.0))?;
        let file = check_audio(folder, &comment.audio)?;
        comments.push(json!({
            "mark": comment.mark.0,
            "t0": comment.start_ms,
            "t1": comment.end_ms,
            "file": file,
        }));
    }

    let mode = match kind {
        Kind::Display => "display",
        Kind::Window => "window",
        Kind::Area(_) => "area",
    };
    let manifest = json!({"formatVersion":1, "annotation":{
        "id":clip.capture_id, "createdAtMs":created, "durationMs":clip.duration_ms,
        "target":{"mode":mode}, "video":VIDEO,
        "marks":marks, "keyframes":keyframes, "comments":comments
    }});
    write_new(
        &folder.join("annotation.json"),
        &serde_json::to_vec(&manifest)?,
    )?;
    let (saved, _) = read_clip(folder, &clip.capture_id)?;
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

    fn annotated_clip(folder: &Path) -> Clip {
        let mut clip = fixture(folder);
        let png = folder.join("frame-1.png");
        let audio = folder.join("comment-1.wav");
        write_new(&png, b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
        write_new(&audio, b"RIFFsynthetic").unwrap();
        clip.pictures = vec![Picture { at_ms: 10000, png }];
        clip.marks = vec![
            Mark {
                id: MarkId(1),
                start_ms: 10000,
                end_ms: 12000,
                shape: Shape::Highlight([0.2, 0.3, 0.4, 0.5]),
                picture: Some(0),
            },
            Mark {
                id: MarkId(2),
                start_ms: 15000,
                end_ms: 17000,
                shape: Shape::Ink(vec![[0.1, 0.2], [0.5, 0.6]]),
                picture: Some(0),
            },
            Mark {
                id: MarkId(3),
                start_ms: 20000,
                end_ms: 21000,
                shape: Shape::Pin([0.75, 0.25]),
                picture: None,
            },
        ];
        clip.comments = vec![Comment {
            mark: MarkId(2),
            start_ms: 15500,
            end_ms: 16500,
            audio,
        }];
        clip
    }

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

    #[test]
    fn annotated_bundle_round_trips_marks_pictures_and_comments() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(BUNDLE);
        fs::create_dir(&folder).unwrap();
        let clip = annotated_clip(&folder);
        finish(&folder, &clip, 1800000000000, Kind::Display).unwrap();
        let (capture, saved) = read_clip(&folder, &clip.capture_id).unwrap();
        assert_eq!(saved, clip);
        assert_eq!(capture.data.keyframes.len(), 1);
        assert_eq!(capture.data.keyframes[0].t, 10.0);
        assert_eq!(capture.data.marks.len(), 3);
        assert_eq!(capture.data.marks[0].t0, 10.0);
        assert_eq!(capture.data.marks[0].t1, 12.0);
    }

    #[test]
    fn finish_rejects_invalid_coordinates_and_references() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(BUNDLE);
        fs::create_dir(&folder).unwrap();
        let base = annotated_clip(&folder);

        let mut bad_nan = base.clone();
        bad_nan.marks[0].shape = Shape::Pin([f32::NAN, 0.5]);
        assert!(finish(&folder, &bad_nan, 1, Kind::Window).is_err());

        let mut bad_range = base.clone();
        bad_range.marks[0].shape = Shape::Highlight([0.0, 0.0, 1.5, 0.5]);
        assert!(finish(&folder, &bad_range, 1, Kind::Window).is_err());

        let mut bad_pic = base.clone();
        bad_pic.marks[0].picture = Some(5);
        assert!(finish(&folder, &bad_pic, 1, Kind::Window).is_err());

        let mut bad_time = base.clone();
        bad_time.marks[0].end_ms = bad_time.marks[0].start_ms - 1;
        assert!(finish(&folder, &bad_time, 1, Kind::Window).is_err());

        let mut bad_empty_ink = base.clone();
        bad_empty_ink.marks[1].shape = Shape::Ink(vec![]);
        assert!(finish(&folder, &bad_empty_ink, 1, Kind::Window).is_err());

        let mut bad_comment = base.clone();
        bad_comment.comments[0].mark = MarkId(99);
        assert!(finish(&folder, &bad_comment, 1, Kind::Window).is_err());

        let mut bad_traversal = base.clone();
        bad_traversal.pictures[0].png = folder.join("../outside.png");
        assert!(finish(&folder, &bad_traversal, 1, Kind::Window).is_err());

        let mut bad_audio_traversal = base.clone();
        bad_audio_traversal.comments[0].audio = folder.join("../outside.wav");
        assert!(finish(&folder, &bad_audio_traversal, 1, Kind::Window).is_err());

        let mut bad_ext = base;
        let txt = folder.join("frame-1.txt");
        write_new(&txt, b"not png").unwrap();
        bad_ext.pictures[0].png = txt;
        assert!(finish(&folder, &bad_ext, 1, Kind::Window).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn finish_and_read_clip_reject_symlinked_media() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join(BUNDLE);
        fs::create_dir(&folder).unwrap();
        let outside = temp.path().join("outside.png");
        write_new(&outside, b"\x89PNG\r\n\x1a\nsynthetic").unwrap();
        let mut clip = fixture(&folder);
        let link = folder.join("frame-1.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        clip.pictures = vec![Picture {
            at_ms: 1000,
            png: link,
        }];
        assert!(finish(&folder, &clip, 1, Kind::Window).is_err());
    }
}
