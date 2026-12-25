//! Read-only Hex Annotate bundles. Media is never opened by the reader.
pub mod generation;
pub mod media;
pub mod note;
pub mod notebook;
pub mod share;
use super::file_reads;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// Legacy scrawl word and mark times are seconds; Hex v1 times are converted from milliseconds.
pub const WORD_WINDOW_SECONDS: f64 = 3.0;
pub const WORD_END_LIMIT_SECONDS: f64 = 8.0;
pub const BUNDLE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MANIFEST_MAX_BYTES: u64 = 16 * 1024 * 1024;
const HEX_MANIFEST_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const IMAGE_MAX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Scrawl {
    pub version: serde_json::Value,
    pub id: String,
    pub created_at_ms: i64,
    pub duration_ms: u64,
    #[serde(deserialize_with = "null_default")]
    pub target: Target,
    #[serde(deserialize_with = "null_default")]
    pub transcript: Transcript,
    #[serde(deserialize_with = "lenient_text")]
    pub note: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub no_screen: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub source: Option<String>,
    #[serde(deserialize_with = "lenient_option")]
    pub device: Option<DeviceInfo>,
    #[serde(deserialize_with = "null_default")]
    pub marks: Vec<Mark>,
    #[serde(deserialize_with = "null_default")]
    pub keyframes: Vec<Keyframe>,
    /// The recording's file name in the capture folder. Never written back, so an approved copy
    /// cannot name a video it does not hold.
    #[serde(skip_serializing, deserialize_with = "lenient_text")]
    pub video: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DeviceInfo {
    #[serde(deserialize_with = "lenient_text")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub model: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub system: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub app: Option<String>,
    #[serde(deserialize_with = "lenient_text")]
    pub app_short_version: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Target {
    pub mode: Option<String>,
    pub app: Option<String>,
    pub window_title: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Transcript {
    pub source: Option<String>,
    pub model: Option<String>,
    pub text: String,
    #[serde(deserialize_with = "null_default")]
    pub segments: Vec<Word>,
    #[serde(deserialize_with = "null_default")]
    pub words: Vec<Word>,
    #[serde(deserialize_with = "lenient_option")]
    pub missing: Option<MissingTranscript>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MissingTranscript {
    #[serde(deserialize_with = "lenient_text")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "lenient_option")]
    pub retry: Option<bool>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Word {
    pub t0: f64,
    pub t1: f64,
    pub text: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mark {
    pub id: serde_json::Value,
    pub t0: f64,
    pub t1: f64,
    pub box_norm: Option<[f32; 4]>,
    pub shape: Option<String>,
    pub description: Option<String>,
    pub frame: Option<FrameRef>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum FrameRef {
    Index(u64),
    File(String),
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Keyframe {
    pub index: u64,
    pub t: f64,
    pub reason: Option<String>,
    pub file: Option<String>,
    pub event: serde_json::Value,
}
#[derive(Clone, Debug)]
pub struct Capture {
    pub folder: PathBuf,
    pub data: Scrawl,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HexPackage {
    format_version: u64,
    #[serde(default)]
    annotation: serde_json::Value,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CropMeta {
    #[serde(deserialize_with = "null_default")]
    target: TargetMeta,
    #[serde(deserialize_with = "null_default")]
    autocrop: Option<AutocropMeta>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct TargetMeta {
    frame: Option<TargetFrameMeta>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct TargetFrameMeta {
    width: f64,
    height: f64,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct AutocropMeta {
    #[serde(deserialize_with = "null_default")]
    crops: Vec<KeyframeCropMeta>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct KeyframeCropMeta {
    index: u64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
const MIN_MARK_SIZE: f64 = 0.01;
const EDGE_EPS: f64 = 1e-6;
fn find_frame<'a>(keyframes: &'a [Keyframe], reference: Option<&FrameRef>) -> Option<&'a Keyframe> {
    match reference? {
        FrameRef::Index(index) => keyframes.iter().find(|f| f.index == *index),
        FrameRef::File(file) => keyframes.iter().find(|f| {
            f.file.as_ref().is_some_and(|name| {
                name.replace('\\', "/") == file.replace('\\', "/")
                    || Path::new(&name.replace('\\', "/")).file_name()
                        == Path::new(&file.replace('\\', "/")).file_name()
            })
        }),
    }
}
fn is_full_frame(frame: &Keyframe) -> bool {
    frame.file.as_deref().is_some_and(|file| {
        let normalized = file.replace('\\', "/");
        matches!(
            Path::new(&normalized).components().next(),
            Some(Component::Normal(part)) if part == "frames-full"
        )
    })
}
fn convert_mark_box(
    raw: [f32; 4],
    crop: Option<(&KeyframeCropMeta, &TargetFrameMeta)>,
) -> Option<[f32; 4]> {
    if !raw.iter().all(|v| v.is_finite()) {
        return None;
    }
    let (mut x0, mut y0) = (f64::from(raw[0].min(raw[2])), f64::from(raw[1].min(raw[3])));
    let (mut x1, mut y1) = (f64::from(raw[0].max(raw[2])), f64::from(raw[1].max(raw[3])));
    if x1 < 0.0 || x0 > 1.0 || y1 < 0.0 || y0 > 1.0 {
        return None;
    }
    x0 = x0.clamp(0.0, 1.0);
    y0 = y0.clamp(0.0, 1.0);
    x1 = x1.clamp(0.0, 1.0);
    y1 = y1.clamp(0.0, 1.0);
    if let Some((crop, target)) = crop {
        let valid_target = target.width.is_finite()
            && target.height.is_finite()
            && target.width > 0.0
            && target.height > 0.0;
        let valid_crop = crop.x.is_finite()
            && crop.y.is_finite()
            && crop.width.is_finite()
            && crop.height.is_finite()
            && crop.width > 0.0
            && crop.height > 0.0;
        if valid_target && valid_crop {
            let cx0 = crop.x / target.width;
            let cy0 = crop.y / target.height;
            let cw = crop.width / target.width;
            let ch = crop.height / target.height;
            let cx1 = cx0 + cw;
            let cy1 = cy0 + ch;
            if cx0.is_finite()
                && cy0.is_finite()
                && cx1.is_finite()
                && cy1.is_finite()
                && cw > 0.0
                && ch > 0.0
            {
                let outside = (x1 < cx0 - EDGE_EPS
                    || (x1 <= cx0 + EDGE_EPS && x0 < cx0 - EDGE_EPS))
                    || (x0 > cx1 + EDGE_EPS || (x0 >= cx1 - EDGE_EPS && x1 > cx1 + EDGE_EPS))
                    || (y1 < cy0 - EDGE_EPS || (y1 <= cy0 + EDGE_EPS && y0 < cy0 - EDGE_EPS))
                    || (y0 > cy1 + EDGE_EPS || (y0 >= cy1 - EDGE_EPS && y1 > cy1 + EDGE_EPS));
                if outside {
                    return None;
                }
                x0 = ((x0 - cx0) / cw).clamp(0.0, 1.0);
                y0 = ((y0 - cy0) / ch).clamp(0.0, 1.0);
                x1 = ((x1 - cx0) / cw).clamp(0.0, 1.0);
                y1 = ((y1 - cy0) / ch).clamp(0.0, 1.0);
            }
        }
    }
    let mut x = x0;
    let mut y = y0;
    let mut w = (x1 - x0).max(0.0);
    let mut h = (y1 - y0).max(0.0);
    if w < MIN_MARK_SIZE {
        let center = (x0 + x1) * 0.5;
        w = MIN_MARK_SIZE;
        x = (center - w * 0.5).clamp(0.0, 1.0 - w);
    }
    if h < MIN_MARK_SIZE {
        let center = (y0 + y1) * 0.5;
        h = MIN_MARK_SIZE;
        y = (center - h * 0.5).clamp(0.0, 1.0 - h);
    }
    Some([x as f32, y as f32, w as f32, h as f32])
}
fn normalize_mark_boxes(mut data: Scrawl, meta: &CropMeta) -> Scrawl {
    let target = meta.target.frame.as_ref();
    let crops = meta.autocrop.as_ref().map(|a| a.crops.as_slice());
    for mark in &mut data.marks {
        let Some(raw) = mark.box_norm else {
            continue;
        };
        let crop = target.zip(crops).and_then(|(target, crops)| {
            let frame = find_frame(&data.keyframes, mark.frame.as_ref())?;
            if is_full_frame(frame) {
                return None;
            }
            crops
                .iter()
                .find(|c| c.index == frame.index)
                .map(|c| (c, target))
        });
        mark.box_norm = convert_mark_box(raw, crop);
    }
    data
}
fn null_default<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}
fn lenient_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(T::deserialize(value).ok())
}
fn lenient_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(lenient_option::<_, String>(d)?.filter(|s| !s.trim().is_empty()))
}
impl Capture {
    pub fn app(&self) -> &str {
        self.data
            .target
            .app
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Screen capture")
    }
    pub fn title(&self) -> &str {
        self.data
            .target
            .window_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled capture")
    }
    pub fn word_count(&self) -> usize {
        if self.data.transcript.words.is_empty() {
            self.data.transcript.text.split_whitespace().count()
        } else {
            self.data.transcript.words.len()
        }
    }
    pub fn frame_for_mark(&self, mark: &Mark) -> Option<&Keyframe> {
        find_frame(&self.data.keyframes, mark.frame.as_ref())
    }
    pub fn words_for_mark(&self, mark: &Mark) -> Vec<&Word> {
        let start = (mark.t0 - WORD_WINDOW_SECONDS).max(0.0);
        let initial_end = mark.t1 + WORD_WINDOW_SECONDS;
        let limit = mark.t1 + WORD_END_LIMIT_SECONDS;
        let sentence_end = self
            .data
            .transcript
            .words
            .iter()
            .filter(|w| {
                w.t1 >= initial_end
                    && w.t1 <= limit
                    && w.text
                        .trim_end_matches(['\"', '\'', ')'])
                        .ends_with(['.', '?', '!'])
            })
            .map(|w| w.t1);
        let segment_end = self
            .data
            .transcript
            .segments
            .iter()
            .filter(|s| s.t1 >= initial_end && s.t1 <= limit)
            .map(|s| s.t1);
        let end = sentence_end
            .chain(segment_end)
            .min_by(f64::total_cmp)
            .unwrap_or(limit);
        self.data
            .transcript
            .words
            .iter()
            .filter(|w| w.t1 >= start && w.t0 <= end && w.t1 <= end && w.t1 >= w.t0)
            .collect()
    }
    /// Where the capture's video should be. Only a plain `.mp4` name inside the capture folder
    /// counts; anything else is treated as no video. Does not touch the disk.
    pub fn video_path(&self) -> Option<PathBuf> {
        let name = self.data.video.as_deref()?;
        let relative = Path::new(name);
        let mut parts = relative.components();
        let plain = matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        ) && !name.contains(['/', '\\', ':'])
            && !name.chars().any(char::is_control);
        let mp4 = relative
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("mp4"));
        (plain && mp4).then(|| self.folder.join(relative))
    }
    /// Only PNGs below the frame directories may reach the image decoder.
    pub fn frame_path(&self, frame: &Keyframe) -> io::Result<PathBuf> {
        let file = frame
            .file
            .as_deref()
            .ok_or_else(|| invalid("Frame has no image"))?
            .replace('\\', "/");
        let relative = Path::new(&file);
        let parts: Vec<_> = relative.components().collect();
        if parts.len() < 2
            || file.contains(':')
            || !parts.iter().all(|p| matches!(p, Component::Normal(_)))
            || !matches!(parts[0], Component::Normal(s) if s == "frames" || s == "frames-full" || s == "frames-clean")
            || !relative
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("png"))
        {
            return Err(invalid(
                "Frame image must be a PNG inside the bundle's frames folder",
            ));
        }
        let path = self.folder.join(relative);
        if file_reads::checked_metadata(&path)?.len() > IMAGE_MAX_BYTES {
            return Err(invalid("Frame image exceeds 32 MB"));
        }
        Ok(path)
    }
}
/// Whether a video is a regular file reached without links. Reads its metadata only.
pub fn check_video(path: &Path) -> io::Result<()> {
    file_reads::checked_metadata(path).map(drop)
}
#[derive(Default)]
pub struct Scan {
    pub captures: Vec<Capture>,
    pub errors: Vec<String>,
    pub unreadable_roots: Vec<PathBuf>,
}
pub fn captures_dir() -> Option<PathBuf> {
    // Overrides also keep headless renders away from the owner's captures.
    crate::env_var("SIDENOTE_CAPTURES_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            #[cfg(windows)]
            {
                std::env::var_os("LOCALAPPDATA")
                    .map(|root| PathBuf::from(root).join("scrawl/captures"))
            }
            #[cfg(not(windows))]
            {
                Some(super::paths::data().map_or_else(
                    || crate::platform::data_home().join("scrawl/captures"),
                    |root| root.join("captures"),
                ))
            }
        })
}
pub fn annotation_roots() -> Vec<PathBuf> {
    if let Some(folder) = crate::env_var("SIDENOTE_CAPTURES_DIR") {
        return vec![PathBuf::from(folder)];
    }
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|root| {
                let root = PathBuf::from(root);
                vec![root.join("hex/annotations"), root.join("scrawl/captures")]
            })
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        super::paths::data().map_or_else(
            || {
                let root = crate::platform::data_home();
                vec![root.join("hex/annotations"), root.join("scrawl/captures")]
            },
            |root| vec![root.join("hex/annotations"), root.join("captures")],
        )
    }
}
const LIVE_ROOTS_MAX: usize = 16;

/// The folders of the bundles Hex itself lists. Reading stays with `scan_roots`.
pub fn roots_of(bundles: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for bundle in bundles {
        let named = is_hex_package(bundle)
            || bundle
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("scrawl"));
        let Some(root) = bundle.parent().filter(|_| named && plain_local(bundle)) else {
            continue;
        };
        if roots.len() < LIVE_ROOTS_MAX && !roots.iter().any(|known| known.as_path() == root) {
            roots.push(root.to_owned());
        }
    }
    roots
}
/// A drive or `/` rooted path with no `..`. Verbatim (`\\?\`) and UNC spellings are skipped:
/// a second spelling of a guessed root would move its captures' note-storage key.
fn plain_local(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| match part {
            Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_)),
            Component::RootDir | Component::Normal(_) => true,
            Component::CurDir | Component::ParentDir => false,
        })
}
/// The guessed roots, then any other folder Hex reports. Hex lists one copy of
/// a duplicated id (the `.hexannotation`), so its list alone could hide the
/// legacy root; the guessed spelling also stays first because a capture's saved
/// note location is keyed by its folder path. Hex unavailable adds nothing.
pub fn discovered_roots(listed: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    let overridden = crate::env_var("SIDENOTE_CAPTURES_DIR").is_some();
    let live = listed
        .filter(|_| !overridden)
        .map(|bundles| roots_of(&bundles))
        .unwrap_or_default();
    merge_roots(annotation_roots(), live)
}
pub fn merge_roots(mut roots: Vec<PathBuf>, live: Vec<PathBuf>) -> Vec<PathBuf> {
    for root in live {
        if !roots.iter().any(|known| same_root(known, &root)) {
            roots.push(root);
        }
    }
    roots
}
fn same_root(a: &Path, b: &Path) -> bool {
    a.components().count() == b.components().count()
        && a.components().zip(b.components()).all(|(x, y)| {
            x == y || (cfg!(windows) && x.as_os_str().eq_ignore_ascii_case(y.as_os_str()))
        })
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn bundle_size(folder: &Path, max: u64) -> io::Result<u64> {
    if !file_reads::directory(folder) {
        return Err(invalid("Bundle is not a regular folder"));
    }
    let mut pending = vec![(folder.to_owned(), 0)];
    let mut size = 0u64;
    let mut entries = 0usize;
    while let Some((folder, depth)) = pending.pop() {
        if depth > 32 {
            return Err(invalid("Bundle is nested too deeply"));
        }
        for entry in ({
            #[cfg(tenwh_r2)]
            crate::core::file_reads::r2::count(4, 1);
            fs::read_dir
        })(folder)?
        {
            let entry = entry?;
            entries += 1;
            if entries > 100_000 {
                return Err(invalid("Bundle has too many files"));
            }
            let meta = ({
                #[cfg(tenwh_r2)]
                crate::core::file_reads::r2::count(3, 1);
                fs::symlink_metadata
            })(entry.path())?;
            if crate::platform::linked(&meta) {
                return Err(invalid("Bundle contains a linked file or folder"));
            }
            if meta.is_dir() {
                pending.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                size = size.saturating_add(meta.len());
                if size > max {
                    return Err(invalid("Bundle exceeds 2 GB and was skipped"));
                }
            }
        }
    }
    Ok(size)
}
fn is_hex_package(folder: &Path) -> bool {
    folder
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("hexannotation"))
}

pub fn source_manifest_missing(folder: &Path) -> bool {
    let manifest = if is_hex_package(folder) {
        "annotation.json"
    } else {
        "scrawl.json"
    };
    file_reads::checked_metadata(&folder.join(manifest))
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn hex_times(mut data: Scrawl) -> Scrawl {
    for word in data
        .transcript
        .words
        .iter_mut()
        .chain(data.transcript.segments.iter_mut())
    {
        word.t0 /= 1000.0;
        word.t1 /= 1000.0;
    }
    for mark in &mut data.marks {
        mark.t0 /= 1000.0;
        mark.t1 /= 1000.0;
    }
    for frame in &mut data.keyframes {
        frame.t /= 1000.0;
    }
    data
}
pub(super) fn to_corner_boxes(data: &mut Scrawl) {
    for mark in &mut data.marks {
        if let Some([x, y, w, h]) = mark.box_norm {
            mark.box_norm = Some([x, y, x + w, y + h]);
        }
    }
}
fn read_manifest(folder: &Path) -> io::Result<(std::sync::Arc<[u8]>, Scrawl)> {
    if is_hex_package(folder) {
        let bytes = file_reads::read(&folder.join("annotation.json"), HEX_MANIFEST_MAX_BYTES)?;
        let package: HexPackage = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("Could not parse annotation.json"))?;
        if package.format_version > 1 {
            return Err(invalid(&format!(
                "annotation.json formatVersion {} is a future format",
                package.format_version
            )));
        }
        if package.format_version != 1 {
            return Err(invalid("annotation.json formatVersion must be 1"));
        }
        let crop_meta = CropMeta::deserialize(&package.annotation)
            .ok()
            .unwrap_or_default();
        let data: Scrawl = serde_json::from_value(package.annotation)
            .map_err(|_| invalid("Could not parse annotation.json"))?;
        return Ok((bytes, normalize_mark_boxes(hex_times(data), &crop_meta)));
    }
    let bytes = file_reads::read(&folder.join("scrawl.json"), MANIFEST_MAX_BYTES)?;
    let crop_meta: CropMeta = serde_json::from_slice(&bytes).ok().unwrap_or_default();
    let data: Scrawl =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Could not parse scrawl.json"))?;
    Ok((bytes, normalize_mark_boxes(data, &crop_meta)))
}
const SCREEN_STORE_DIR: &str = "sidenote-screen";
const SCREEN_SAVED_DIR: &str = "saved";
const SCREEN_BUNDLE_NAME: &str = "clip.hexannotation";

fn valid_screen_id(id: &str) -> bool {
    id.starts_with("sn-")
        && (4..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn private_screen_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() || crate::platform::linked(&meta) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return false;
        }
    }
    true
}

fn own_screen_root() -> Option<PathBuf> {
    let local = crate::platform::local_home();
    if local.as_os_str().is_empty() || !plain_local(&local) {
        return None;
    }
    let root = local.join(SCREEN_STORE_DIR);
    (root.ancestors().all(file_reads::directory) && private_screen_dir(&root)).then_some(root)
}

fn own_screen_bundle_id(folder: &Path, own_root: &Path) -> Option<String> {
    if !plain_local(folder) || !plain_local(own_root) {
        return None;
    }
    let folder_parts: Vec<_> = folder.components().collect();
    let root_parts: Vec<_> = own_root.components().collect();
    if folder_parts.len() != root_parts.len() + 3 {
        return None;
    }
    let prefix_matches = folder_parts[..root_parts.len()]
        .iter()
        .zip(&root_parts)
        .all(|(x, y)| {
            x == y || (cfg!(windows) && x.as_os_str().eq_ignore_ascii_case(y.as_os_str()))
        });
    if !prefix_matches {
        return None;
    }
    let (
        Some(Component::Normal(id)),
        Some(Component::Normal(saved)),
        Some(Component::Normal(leaf)),
    ) = (
        folder_parts.get(root_parts.len()),
        folder_parts.get(root_parts.len() + 1),
        folder_parts.get(root_parts.len() + 2),
    )
    else {
        return None;
    };
    let (Some(id), Some(saved), Some(leaf)) = (id.to_str(), saved.to_str(), leaf.to_str()) else {
        return None;
    };
    if !valid_screen_id(id) || saved != SCREEN_SAVED_DIR || leaf != SCREEN_BUNDLE_NAME {
        return None;
    }
    let slot = own_root.join(id);
    let saved_dir = slot.join(SCREEN_SAVED_DIR);
    let bundle_dir = saved_dir.join(SCREEN_BUNDLE_NAME);
    (own_root.ancestors().all(file_reads::directory)
        && private_screen_dir(own_root)
        && private_screen_dir(&slot)
        && private_screen_dir(&saved_dir)
        && private_screen_dir(&bundle_dir))
    .then(|| id.to_owned())
}

/// Reads an own screen recording without the 2 GiB import cap, and every other bundle with it.
pub(crate) fn read_capture_for_source(folder: &Path) -> io::Result<Capture> {
    let root = own_screen_root();
    read_capture_for_root(folder, root.as_deref())
}

pub(crate) fn read_capture_for_root(folder: &Path, own_root: Option<&Path>) -> io::Result<Capture> {
    if let Some(id) = own_root.and_then(|root| own_screen_bundle_id(folder, root)) {
        let capture = read_own_capture(folder)?;
        if capture.data.id != id {
            return Err(invalid("Screen capture id does not match its folder"));
        }
        return Ok(capture);
    }
    read_capture(folder)
}

pub fn read_capture(folder: &Path) -> io::Result<Capture> {
    read_capture_within(folder, BUNDLE_MAX_BYTES)
}

/// A recording made on this PC. It can be longer than an import may be.
pub(crate) fn read_own_capture(folder: &Path) -> io::Result<Capture> {
    read_capture_within(folder, u64::MAX)
}

fn read_capture_within(folder: &Path, max: u64) -> io::Result<Capture> {
    bundle_size(folder, max)?;
    let (_, mut data) = read_manifest(folder)?;
    // Sort the frames, never the marks: mark numbers are their stable capture order.
    data.keyframes
        .sort_by(|a, b| a.t.total_cmp(&b.t).then(a.index.cmp(&b.index)));
    Ok(Capture {
        folder: folder.to_owned(),
        data,
    })
}
pub fn scan(folder: &Path) -> Scan {
    let mut scan = Scan::default();
    let entries = match ({
        #[cfg(tenwh_r2)]
        crate::core::file_reads::r2::count(4, 1);
        fs::read_dir
    })(folder)
    {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return scan,
        Err(_) => {
            scan.errors
                .push("Could not read the Hex captures folder.".into());
            scan.unreadable_roots.push(folder.to_owned());
            return scan;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            scan.errors.push("Could not read a capture folder.".into());
            continue;
        };
        let path = entry.path();
        let hex = is_hex_package(&path);
        if !hex
            && !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("scrawl"))
        {
            continue;
        }
        match read_capture_for_source(&path) {
            Ok(capture) => scan.captures.push(capture),
            Err(e) if hex && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => scan
                .errors
                .push(format!("{}: {e}", entry.file_name().to_string_lossy())),
        }
    }
    scan.captures = dedupe(std::mem::take(&mut scan.captures));
    newest_first(&mut scan.captures);
    scan
}
fn preferred(candidate: &Capture, existing: &Capture) -> bool {
    let candidate_hex = is_hex_package(&candidate.folder);
    let existing_hex = is_hex_package(&existing.folder);
    (!candidate_hex && existing_hex)
        || (candidate_hex == existing_hex && candidate.folder < existing.folder)
}
pub fn valid_capture_id(id: &str) -> bool {
    !id.is_empty() && id.chars().nth(128).is_none() && !id.chars().any(char::is_control)
}
fn dedupe(captures: Vec<Capture>) -> Vec<Capture> {
    let mut ids = std::collections::HashMap::new();
    let mut out = Vec::new();
    for capture in captures {
        let id = capture.data.id.clone();
        if !valid_capture_id(&id) {
            out.push(capture);
            continue;
        }
        if let Some(&index) = ids.get(&id) {
            if preferred(&capture, &out[index]) {
                out[index] = capture;
            }
        } else {
            ids.insert(id, out.len());
            out.push(capture);
        }
    }
    out
}
fn newest_first(captures: &mut [Capture]) {
    captures.sort_by(|a, b| {
        b.data
            .created_at_ms
            .cmp(&a.data.created_at_ms)
            .then(a.folder.cmp(&b.folder))
    });
}
/// Keeps earlier captures that a scan could not read, so a failed read never looks like a deletion.
pub fn keep_unread(
    captures: &mut Vec<Capture>,
    previous: &[Capture],
    unreadable_roots: &[PathBuf],
    had_errors: bool,
) {
    for prev in previous {
        let id = super::note_catalog::capture_id(prev);
        let present = captures
            .iter()
            .any(|c| c.folder == prev.folder || super::note_catalog::capture_id(c) == id);
        let unread = unreadable_roots
            .iter()
            .any(|root| prev.folder.starts_with(root))
            || (had_errors && prev.folder.exists());
        if !present && unread {
            captures.push(prev.clone());
        }
    }
    newest_first(captures);
}
pub fn scan_roots(roots: &[PathBuf]) -> Scan {
    let mut merged = Scan::default();
    for root in roots {
        let mut scan = scan(root);
        merged.captures.append(&mut scan.captures);
        merged.errors.append(&mut scan.errors);
        merged.unreadable_roots.append(&mut scan.unreadable_roots);
    }
    merged.captures = dedupe(std::mem::take(&mut merged.captures));
    newest_first(&mut merged.captures);
    merged
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod notebook_tests;
