//! Capture review, explicit approval and locally saved annotation notes.
mod filmstrip;
pub(super) mod move_note;
mod note_links;
pub(super) mod notebooks;
mod pictures;
pub(super) use move_note::{
    meeting_menu_row as move_note_meeting_row, on_key as move_note_key,
    overlay as move_note_overlay,
};
mod video;
mod workflow;
use super::{
    Event, State,
    edit_worker::CompletionGuard,
    hex, nav, roles,
    theme::{self, Palette},
    widgets::{
        ButtonRole, COLUMN, SIDE_GUTTER, icon_button, link, page_shell, pressable, screen_header,
        state::{empty_state, error_state, loading_state},
    },
};
use crate::ui::kit::tokens::{Radius, Size, Space, corner, row_height};
use rune::{Color, El, Image, ImageCache, Key, Span, TextEdit, col, el, row, text};
use rune_kit::{Kit, Menu, MenuItem, Placement, TextArea};
use sidenote::{
    core::{
        MANUAL, ManualTask,
        annotations::{
            self, Capture, Keyframe, Mark, Scan, Word,
            generation::{self, Epoch, Progress, Ticket},
            media::{self, ApprovedCapture, ReviewFrame},
            note,
        },
        file_reads, manual_picture_source,
        memory::{
            AnnotationRef, MemoryProposal, MemorySource, MemoryStore, ProposalOp, RecordType,
            proposal_id,
        },
        set_manual_picture_source,
    },
    hex_engine::HexEngine,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
pub(super) use workflow::MarkScreen;
pub(super) use workflow::agents_section;
pub(super) use workflow::new_button;
use workflow::*;

pub(in crate::ui) const PICTURE_MISSING_TEXT: &str = "This picture is no longer on this computer.";

pub(in crate::ui) enum PictureLinkState<'a> {
    Present { title: &'a str, step: Option<usize> },
    Unknown,
    Missing,
}

const SOURCE_UNAVAILABLE: &str = "Source unavailable. Sidenote could not find this capture in Hex.";
const CAPTURES_FOLDER_MISSING: &str = "Could not find the Hex captures folder.";
const BLOCK_IMAGE_WIDTH: f32 = 260.0;
const BLOCK_IMAGE_RADIUS: f32 = crate::ui::kit::tokens::Radius::ROW;
const BLOCK_GAP: f32 = crate::ui::kit::tokens::Space::X20;
const BLOCK_ROW_GAP: f32 = 22.0;
const BLOCK_SIDE_BY_SIDE_MIN: f32 = 460.0;
const MARK_OUTLINE: Color = Color::BLACK;
const MARK_EDGE: Color = Color::WHITE;
const MARK_BADGE_LARGE: f32 = 23.0;
const MARK_BADGE_SMALL: f32 = 18.0;
const PLACE_LIMIT: usize = 64;
const LIST_PLACE: &str = "list";
const ROW_KEY: &str = "annotation-row-";
const PICK_KEY: &str = "meeting-capture-pick-";

#[derive(Clone, Default)]
struct PlaceMemory {
    offset: f32,
    /// The offset to return to once the frame images have their final height.
    restore: Option<f32>,
    opener: Option<String>,
}
type PlaceStore = Rc<RefCell<BTreeMap<String, PlaceMemory>>>;

fn capture_view_place(capture_key: &str, view: &str) -> String {
    format!("capture-{capture_key}-{view}")
}

fn capture_place(c: &Capture, view: &str) -> String {
    capture_view_place(&media::capture_key(c), view)
}

fn notebook_place(id: &str, view: &str) -> String {
    format!("notebook-{id}-{view}")
}

fn capture_view(s: &State) -> &'static str {
    if s.annotations.busy || s.annotations.note_open {
        "note"
    } else if s.annotations.review.is_some() {
        "review"
    } else if s.annotations.transcript {
        "transcript"
    } else if s.annotations.filmstrip {
        "filmstrip"
    } else {
        "blocks"
    }
}

fn with_place(places: &PlaceStore, key: &str, update: impl FnOnce(&mut PlaceMemory)) {
    let mut all = places.borrow_mut();
    if !all.contains_key(key)
        && all.len() >= PLACE_LIMIT
        && let Some(first) = all.keys().next().cloned()
    {
        all.remove(&first);
    }
    update(all.entry(key.into()).or_default());
}

fn remember_opener(s: &State, place: String, control: &str) {
    with_place(&s.annotations.places, &place, |memory| {
        memory.opener = Some(control.into());
    });
}

fn remember_capture_opener(s: &State, capture_key: &str, control: &str) {
    remember_opener(s, capture_view_place(capture_key, capture_view(s)), control);
}

/// Puts the keyboard back on the control that left this place. The full page does this when its
/// place mounts; the meeting's Steps tab has no place marker, so it asks here.
fn focus_opener(s: &State, place: &str, tx: &mut rune::Tx) {
    let opener = s
        .annotations
        .places
        .borrow()
        .get(place)
        .and_then(|memory| memory.opener.clone());
    if let Some(control) = opener {
        tx.focus_when_shown(control, tx.focus_visible());
    }
}

/// Moves focus to Refresh when a scan removed the focused capture. Left alone, Rune hands focus
/// to the next row, and Enter opens a capture the person never chose.
pub(super) fn leave_removed_row(s: &State, tx: &mut rune::Tx) {
    let removed = tx
        .focused()
        .and_then(|focused| focused.strip_prefix(ROW_KEY))
        .is_some_and(|key| {
            !s.annotations
                .captures
                .iter()
                .any(|capture| media::capture_key(capture) == key)
        });
    if removed {
        tx.focus("annotations-refresh", tx.focus_visible());
        if tx.focus_visible() {
            tx.scroll_into_view_in("annotations-pane", "annotations-refresh");
        }
    }
}

/// Does the same for the capture picker in a meeting, which is gone once one capture is left.
/// Focus moves to the open tab.
pub(super) fn leave_removed_pick(s: &State, tx: &mut rune::Tx) {
    let Some(key) = tx
        .focused()
        .and_then(|focused| focused.strip_prefix(PICK_KEY))
    else {
        return;
    };
    let Some(meeting) = s.current() else {
        return;
    };
    let captures = s.meeting_pictures(&meeting.id);
    let shown = captures.len() > 1
        && captures
            .iter()
            .any(|capture| media::capture_key(capture) == key);
    if !shown {
        let tab = if captures.is_empty() { 0 } else { 3 };
        tx.focus(super::meeting::READING_TAB_KEYS[tab], tx.focus_visible());
    }
}

fn track_place_scroll(s: &State, viewport: El, place: String) -> El {
    let places = s.annotations.places.clone();
    viewport.chain_scroll_offset(move |at| {
        if at.source != rune::ScrollSource::None {
            with_place(&places, &place, |memory| {
                memory.offset = at.offset[1];
                if at.source != rune::ScrollSource::Programmatic {
                    memory.restore = None;
                }
            });
        }
    })
}

fn place_marker(place: String) -> El {
    el().key(format!("annotation-place-{place}"))
        .absolute(0.0, 0.0)
        .on_mount(move |s: &mut State, tx: &mut rune::Tx| {
            if s.annotations.pending_jump.is_some() {
                return;
            }
            let memory = s.annotations.places.borrow().get(&place).cloned();
            let y = memory
                .as_ref()
                .map_or(0.0, |memory| memory.restore.unwrap_or(memory.offset));
            if y > 0.0 && frames_loading(s) {
                with_place(&s.annotations.places, &place, |memory| {
                    memory.restore = Some(y);
                });
            }
            tx.scroll_to_instant("annotations-pane", 0.0, y);
            if let Some(control) = memory.and_then(|memory| memory.opener) {
                tx.focus_when_shown(control, tx.focus_visible());
            }
        })
}

/// Returns to the saved offset again once the frame images have their final height. The page
/// is shorter while they load, so the first try can stop too early.
fn place_restore_marker(place: String) -> El {
    el().key(format!("annotation-place-restore-{place}"))
        .absolute(0.0, 0.0)
        .on_mount(move |s: &mut State, tx: &mut rune::Tx| {
            let restore = drop_place_restore(s, &place);
            if let Some(y) = restore
                && s.annotations.pending_jump.is_none()
            {
                tx.scroll_to_instant("annotations-pane", 0.0, y);
            }
        })
}

fn drop_place_restore(s: &State, place: &str) -> Option<f32> {
    s.annotations
        .places
        .borrow_mut()
        .get_mut(place)
        .and_then(|memory| memory.restore.take())
}

fn queue_place_jump(s: &mut State, target: String) {
    s.annotations.jump_nonce += 1;
    s.annotations.pending_jump = Some((s.annotations.jump_nonce, target));
}

const FRAME_TARGET: &str = "annotation-frame-";

fn blocks_showing(s: &State) -> bool {
    let a = &s.annotations;
    !a.filmstrip && !a.transcript && !a.note_open && a.review.is_none()
}

/// A jump to a frame waits until every frame image has its final height, because an image
/// that loads later would push the frame out of view.
fn jump_ready(s: &State, target: &str) -> bool {
    !target.starts_with(FRAME_TARGET) || !blocks_showing(s) || frames_ready(s) == Some(true)
}

fn frames_loading(s: &State) -> bool {
    matches!(capture_view(s), "blocks" | "filmstrip") && frames_ready(s) == Some(false)
}

/// Whether every frame image of the open capture has its final height. None without one.
fn frames_ready(s: &State) -> Option<bool> {
    let a = &s.annotations;
    a.captures
        .iter()
        .find(|c| Some(&c.folder) == a.selected.as_ref())
        .map(|c| {
            a.images.len() == c.data.keyframes.len()
                && a.images
                    .iter()
                    .flatten()
                    .all(|image| image.size().is_some() || image.error().is_some())
        })
}

fn jump_marker(nonce: u64, target: String) -> El {
    el().key(format!("annotation-jump-{nonce}"))
        .absolute(0.0, 0.0)
        .on_mount(move |s: &mut State, tx: &mut rune::Tx| {
            if s.annotations
                .pending_jump
                .as_ref()
                .is_some_and(|(pending, _)| *pending == nonce)
            {
                s.annotations.pending_jump = None;
                if target.starts_with(FRAME_TARGET) && !blocks_showing(s) {
                    return;
                }
                let scroll_key = if s.annotations.open {
                    "annotations-pane"
                } else {
                    "meeting-scroll"
                };
                tx.scroll_to_instant(scroll_key, 0.0, 0.0);
                tx.scroll_key_to(target.clone(), 12.0);
            }
        })
}

fn pending_jump_marker(s: &State) -> Option<El> {
    let (nonce, target) = s.annotations.pending_jump.clone()?;
    jump_ready(s, &target).then(|| jump_marker(nonce, target))
}

fn copy_ready_mount(s: &State) -> Option<El> {
    let nonce = s.annotations.copy_ready.as_ref()?.0;
    Some(
        el().absolute(0.0, 0.0)
            .key(format!("annotation-copy-ready-{nonce}"))
            .on_mount(move |s: &mut State, tx: &mut rune::Tx| s.copy_ready_picture(nonce, tx)),
    )
}

fn status_line(s: &State, p: Palette) -> Option<El> {
    if s.annotations.status.is_empty() {
        return None;
    }
    Some(
        roles::SMALL
            .wrap(&s.annotations.status, p.soft)
            .role("status"),
    )
}

fn prune_capture_places(places: &PlaceStore, captures: &[Capture]) {
    let live: std::collections::BTreeSet<String> =
        captures.iter().map(media::capture_key).collect();
    places.borrow_mut().retain(|place, _| {
        let Some(rest) = place.strip_prefix("capture-") else {
            return true;
        };
        let Some((key, _)) = rest.rsplit_once('-') else {
            return true;
        };
        live.contains(key)
    });
}

#[derive(Default)]
pub struct Annotations {
    pub(super) response_time: u64,
    pub open: bool,
    notebooks: notebooks::Ui,
    pictures: pictures::Pictures,
    selection: Arc<()>,
    pub(super) captures: Vec<Capture>,
    capture_roots: Vec<PathBuf>,
    thumbnails: BTreeMap<PathBuf, Option<Image>>,
    errors: Vec<String>,
    pub(super) selected: Option<PathBuf>,
    transcript: bool,
    filmstrip: bool,
    pub(super) filmstrip_step: usize,
    menu_open: bool,
    loading: bool,
    images: Vec<Result<Image, String>>,
    shortcut: Option<String>,
    disabled: bool,
    can_record: bool,
    record_busy: bool,
    review: Option<Vec<ReviewFrame>>,
    dragging: Option<(u64, media::BoxNorm)>,
    preview: Option<ApprovedCapture>,
    preview_images: BTreeMap<u64, Image>,
    approved: Option<ApprovedCapture>,
    drafts: BTreeMap<u64, serde_json::Value>,
    note: Option<serde_json::Value>,
    stream: String,
    busy: bool,
    status: String,
    epoch: Epoch,
    ticket: Option<Ticket>,
    editing: BTreeMap<String, TextEdit>,
    note_images: BTreeMap<u64, Image>,
    note_open: bool,
    source_fingerprint: Option<String>,
    review_source: Option<String>,
    last_review: Option<Vec<ReviewFrame>>,
    options: Option<generation::Options>,
    model: TextEdit,
    model_open: bool,
    other_model: bool,
    copy_nonce: u64,
    copy_busy: Option<u64>,
    copy_ready: Option<(u64, Image)>,
    pending_step: Option<AnnotationRef>,
    places: PlaceStore,
    jump_nonce: u64,
    pending_jump: Option<(u64, String)>,
    note_links: note_links::Ui,
    capture: CaptureWatch,
    pub(super) note_pictures: sidenote::core::note_pictures::NotePictures,
    note_pictures_error: Option<String>,
    note_pictures_seq: u64,
    note_pictures_applied: u64,
    clean_scan_roots: Option<Vec<PathBuf>>,
    hex_folders_known: bool,
    pub(super) move_note: move_note::Ui,
    videos: video::Ui,
}
impl Annotations {
    pub(super) fn with_view(mut self, view: usize) -> Self {
        self.filmstrip = view == 1;
        self.capture_roots = annotations::annotation_roots();
        self
    }

    pub(super) fn working(&self) -> bool {
        self.busy
    }

    /// Drops what the Annotations page had open; a meeting's Steps tab never shows it.
    fn leave_page(&mut self) {
        self.leave_notebook();
        self.review = None;
        self.note_open = false;
        self.menu_open = false;
        self.editing.clear();
    }

    fn leave_notebook(&mut self) {
        self.notebooks.selected = None;
        self.notebooks.shared = None;
        self.notebooks.picker = None;
        self.notebooks.pending = None;
        self.pictures.book_validation = None;
        self.notebooks.images.clear();
        self.notebooks.images_seq = self.notebooks.images_seq.wrapping_add(1);
    }

    #[cfg(test)]
    pub(super) fn selected_capture(&self) -> Option<&std::path::Path> {
        self.selected.as_deref()
    }

    pub(super) fn selected_notebook(&self) -> Option<&str> {
        self.notebooks.selected.as_deref()
    }

    #[cfg(test)]
    pub(super) fn notebook_images(&self) -> &BTreeMap<String, Image> {
        &self.notebooks.images
    }

    #[cfg(test)]
    pub(super) fn notebook_images_seq(&self) -> u64 {
        self.notebooks.images_seq
    }

    pub(super) fn restore_notebook(&mut self, id: Option<String>) -> bool {
        if !self.open || self.notebooks.error.is_some() {
            return false;
        }
        if let Some(id) = id
            && self.notebooks.books.iter().any(|b| b.id == id)
        {
            self.notebooks.selected = Some(id);
            return true;
        }
        false
    }
}
pub enum Msg {
    PicturesReady,
    Thumbnails(BTreeMap<PathBuf, Option<Image>>),
    NotebookImages {
        book_id: String,
        seq: u64,
        result: Result<BTreeMap<String, Image>, String>,
    },
    CaptureRoots(Vec<PathBuf>),
    NotebookDelta {
        id: u64,
        text: String,
    },
    NotebookReady {
        id: u64,
        book_id: String,
        revision: u64,
        result: Result<sidenote::core::annotations::notebook::Document, String>,
    },
    Scanned {
        scan: Scan,
        roots: Option<Vec<PathBuf>>,
        shortcut: Option<String>,
        disabled: bool,
        can_record: bool,
    },
    Images {
        selection: Arc<()>,
        folder: PathBuf,
        images: Vec<Result<Image, String>>,
        fingerprint: Option<String>,
    },
    Recording(Result<(), String>),
    CaptureStatus(CaptureReply),
    Progress {
        id: u64,
        progress: Progress,
    },
    Approved {
        id: u64,
        approved: ApprovedCapture,
    },
    Finished {
        id: u64,
        result: Result<(), String>,
    },
    StepPicture {
        nonce: u64,
        folder: PathBuf,
        result: Result<Image, String>,
    },
    Loaded {
        selection: Arc<()>,
        folder: PathBuf,
        approved: ApprovedCapture,
        note: serde_json::Value,
    },
    NoteLinks(note_links::Reply),
    NotePictures {
        seq: u64,
        result: Result<sidenote::core::note_pictures::NotePictures, String>,
    },
    MoveNote(Option<u64>, move_note::Reply),
    Video(video::Reply),
}

fn images(capture: &Capture, wake: rune::Waker, wait: bool) -> Vec<Result<Image, String>> {
    let cache = ImageCache::new(wake);
    capture
        .data
        .keyframes
        .iter()
        .map(|frame| {
            let path = capture.frame_path(frame).map_err(|e| e.to_string())?;
            let bytes = file_reads::read(&path, annotations::IMAGE_MAX_BYTES)
                .map_err(|_| "Could not read this frame image.".to_owned())?;
            let image = cache.load(bytes);
            if wait {
                image
                    .wait()
                    .map_err(|_| "Could not decode this frame image.".to_owned())?;
            }
            Ok(image)
        })
        .collect()
}
fn marked_step_image(capture: &Capture, frame: &Keyframe) -> Result<Image, String> {
    let path = capture.frame_path(frame).map_err(|e| e.to_string())?;
    let bytes = file_reads::read(&path, annotations::IMAGE_MAX_BYTES)
        .map_err(|_| "Could not read this frame image.".to_owned())?;
    let original = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .map_err(|_| "Could not decode this frame image.".to_owned())?
        .to_rgba8();
    let marks: Vec<_> = capture
        .data
        .marks
        .iter()
        .enumerate()
        .filter(|(_, mark)| {
            capture
                .frame_for_mark(mark)
                .is_some_and(|mark_frame| mark_frame.index == frame.index)
        })
        .filter_map(|(n, mark)| mark.box_norm.map(|box_norm| (n + 1, box_norm)))
        .collect();
    let marked = media::marked(&original, &marks, &[]);
    let image =
        ImageCache::new(Arc::new(|| {})).rgba(marked.width(), marked.height(), marked.into_raw());
    image
        .wait()
        .map_err(|_| "Could not prepare the marked picture.".to_owned())?;
    Ok(image)
}

fn thumbnails(
    root: &std::path::Path,
    captures: &[Capture],
    wake: rune::Waker,
    wait: bool,
) -> BTreeMap<PathBuf, Option<Image>> {
    let cache = ImageCache::new(wake);
    captures
        .iter()
        .filter_map(|c| {
            let (approved, _) = annotations::notebook::load_capture_note(root, c).ok()??;
            let image = approved.approval.frames.first().and_then(|f| {
                let bytes = file_reads::read(
                    &approved.folder.join(&f.marked),
                    annotations::IMAGE_MAX_BYTES,
                )
                .ok()?;
                if blake3::hash(&bytes).to_hex().as_str()
                    != approved.approval.file_hashes[&f.marked]
                {
                    return None;
                }
                let image = cache.load(bytes);
                if wait {
                    image.wait().ok()?;
                }
                Some(image)
            });
            Some((c.folder.clone(), image))
        })
        .collect()
}
fn thumbnail(s: &State, folder: &std::path::Path, key: String, p: Palette) -> El {
    let mut view = el()
        .w(72.0)
        .h(44.0)
        .radius(corner(4.0))
        .fill(p.chip)
        .key(key)
        .role("img")
        .label("Approved frame thumbnail");
    if let Some(Some(image)) = s.annotations.thumbnails.get(folder) {
        view = view.pixels(image.pixels());
    } else {
        view = view.child(
            super::icons::draw(&super::icons::ANNOTATIONS, 18.0, p.faint).absolute(27.0, 13.0),
        );
    }
    view
}
impl State {
    fn begin_annotation_note(&mut self) -> Ticket {
        self.cancel_annotation_note();
        let ticket = self.annotations.epoch.begin();
        self.annotations.ticket = Some(ticket.clone());
        self.annotations.busy = true;
        ticket
    }

    fn spawn_annotation_note(
        &self,
        id: u64,
        work: impl FnOnce(&mut CompletionGuard<Msg>) + Send + 'static,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        let mut guard = CompletionGuard::new(
            self,
            Event::Annotations,
            Msg::Finished {
                id,
                result: Err("The annotation worker stopped. Try writing the note again.".into()),
            },
        );
        std::thread::Builder::new().spawn(move || work(&mut guard))
    }

    fn refresh_annotation_thumbnails(&mut self) {
        if !self.config.features.annotations {
            return;
        }
        let captures = self.annotations.captures.clone();
        let root = self.store.root.clone();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        std::thread::spawn(move || {
            let result = thumbnails(&root, &captures, wake.clone(), false);
            let _ = sender.send(Event::Annotations(Msg::Thumbnails(result)));
            wake();
        });
    }
}
fn hex_hints(settings: &[sidenote::hex_engine::Setting]) -> (Option<String>, bool) {
    let shortcut = settings.iter().filter(|s| !s.secret).find_map(|s| {
        let key = s.key.to_lowercase();
        (key.contains("annotate") && (key.contains("shortcut") || key.contains("hotkey")))
            .then(|| {
                s.value
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .map(str::to_owned)
            })
            .flatten()
    });
    let disabled = settings
        .iter()
        .any(|s| s.key == "labs.annotate" && s.value == false);
    (shortcut, disabled)
}
impl State {
    fn step_action_capture(
        &self,
        folder: &Path,
        keyframe_index: u64,
    ) -> Option<(Capture, usize, Keyframe)> {
        let capture = self
            .annotations
            .captures
            .iter()
            .find(|capture| capture.folder.as_path() == folder)?
            .clone();
        let position = capture
            .data
            .keyframes
            .iter()
            .position(|frame| frame.index == keyframe_index)?;
        let frame = capture.data.keyframes[position].clone();
        Some((capture, position + 1, frame))
    }

    fn make_step_task(&mut self, folder: &Path, keyframe_index: u64) {
        let Some((capture, step, frame)) = self.step_action_capture(folder, keyframe_index) else {
            return;
        };
        let Some(source) = MemorySource::from_annotation_frame(&capture, keyframe_index) else {
            self.annotations.status = "Could not use this picture as a task source.".into();
            return;
        };
        let reference = source.annotation_ref();
        let existing = self.tasks.overrides.manual.iter().find_map(|task| {
            manual_picture_source(task)
                .is_some_and(|source| source.annotation_ref().as_ref() == reference.as_ref())
                .then(|| task.id.clone())
        });
        if let Some(id) = existing {
            self.tasks.notice = Some("Task already exists. Opening it.".into());
            self.set_view(super::tasks::View::Tasks);
            self.open_task(&format!("{MANUAL}/{id}"), 0);
            return;
        }
        let mut task = ManualTask {
            task: step_task_title(&capture, step, &frame),
            mine: Some(true),
            added: self.tasks.today.format("%Y-%m-%d").to_string(),
            ..ManualTask::default()
        };
        set_manual_picture_source(&mut task, &source);
        match self.tasks.store.add_manual(task) {
            Ok((overrides, _)) => {
                self.tasks.overrides = overrides;
                self.rebuild_tasks();
                self.annotations.status = "Task added.".into();
            }
            Err(_) => self.annotations.status = "Could not save the task.".into(),
        }
    }

    fn remember_step(&mut self, folder: &Path, keyframe_index: u64) {
        let Some((capture, step, frame)) = self.step_action_capture(folder, keyframe_index) else {
            return;
        };
        let Some(source) = MemorySource::from_annotation_frame(&capture, keyframe_index) else {
            self.annotations.status = "Could not use this picture as a memory source.".into();
            return;
        };
        let mut proposal = MemoryProposal {
            id: String::new(),
            op: ProposalOp::Add,
            target_id: None,
            text: step_memory_text(&capture, step, &frame),
            record_type: RecordType::Story,
            project: None,
            people: Vec::new(),
            sources: vec![source],
            rationale: format!("Remembered from step {step} of {}.", capture.title()),
            target_updated_at: None,
        };
        proposal.id = proposal_id(&proposal);
        let store = MemoryStore::new(self.store.root.clone());
        self.annotations.status = match store.stage_proposals(std::slice::from_ref(&proposal)) {
            Ok(()) => "Memory proposal queued.".into(),
            Err(_) => "Could not queue the memory proposal.".into(),
        };
    }

    fn copy_step_picture(&mut self, folder: &Path, keyframe_index: u64, tx: &mut rune::Tx) {
        if self.annotations.copy_busy.is_some() {
            self.show_toast("Still preparing the picture...", tx);
            return;
        }
        let Some((capture, _, frame)) = self.step_action_capture(folder, keyframe_index) else {
            return;
        };
        self.annotations.copy_nonce += 1;
        let nonce = self.annotations.copy_nonce;
        let folder = folder.to_path_buf();
        self.annotations.copy_busy = Some(nonce);
        self.annotations.copy_ready = None;
        let mut guard = CompletionGuard::new(
            self,
            Event::Annotations,
            Msg::StepPicture {
                nonce,
                folder: folder.clone(),
                result: Err("Could not prepare the marked picture.".into()),
            },
        );
        std::thread::spawn(move || {
            let result = marked_step_image(&capture, &frame);
            guard.finish(Msg::StepPicture {
                nonce,
                folder,
                result,
            });
        });
    }

    fn copy_ready_picture(&mut self, nonce: u64, tx: &mut rune::Tx) {
        let Some((_, image)) = self
            .annotations
            .copy_ready
            .take_if(|(ready, _)| *ready == nonce)
        else {
            return;
        };
        tx.copy_image_then(&image, |s: &mut State, result, tx| {
            let message = match result {
                Ok(()) => "Picture copied.".into(),
                Err(error) => format!("Could not copy the picture: {error}"),
            };
            s.show_toast(message, tx);
        });
    }

    /// Opens the annotation note a task or memory picture source points at, at its step.
    pub fn open_annotation_step(&mut self, reference: AnnotationRef) {
        if !self.config.features.annotations {
            return;
        }
        let linked_ready = !self.annotations.loading
            && self
                .annotations
                .captures
                .iter()
                .any(|c| c.data.id == reference.capture_id)
            && self.linked_meeting_id(&reference.capture_id).is_some();
        if linked_ready {
            self.annotations.pending_step = None;
            self.show_annotation_step(&reference);
            return;
        }
        self.annotations.pending_step = Some(reference);
        if self.annotations.open {
            self.resolve_annotation_step();
        } else {
            self.open_annotations();
        }
    }

    pub(in crate::ui) fn linked_meeting_id(&self, capture_id: &str) -> Option<&str> {
        if self.annotations.note_pictures_error.is_some() {
            return None;
        }
        let note_id = self.annotations.note_pictures.note_of(capture_id)?;
        let sidenote::core::note_catalog::NoteRef::Meeting(meeting_id) =
            sidenote::core::note_catalog::parse(note_id)?
        else {
            return None;
        };
        self.meetings
            .iter()
            .any(|m| m.id == meeting_id && m.device.is_none())
            .then_some(meeting_id)
    }

    pub(super) fn capture_showing(&self, folder: &Path) -> bool {
        let same_capture = self.annotations.selected.as_deref() == Some(folder);
        if self.annotations.open {
            return same_capture;
        }
        same_capture
            && self.meeting_tab == super::meeting::Tab::Steps
            && self
                .selected
                .as_deref()
                .is_some_and(|id| self.meeting_pictures(id).iter().any(|c| c.folder == folder))
    }

    pub(in crate::ui) fn clear_embedded_step_state(&mut self) {
        self.annotations.transcript = false;
        self.annotations.pending_jump = None;
        self.annotations.copy_ready = None;
        if !self.annotations.open {
            self.annotations.status.clear();
        }
    }

    /// The selected capture's frames as listed, to notice when its loaded images are out of date.
    pub(super) fn selected_frame_files(&self) -> Option<Vec<(u64, Option<String>)>> {
        let selected = self.annotations.selected.as_ref()?;
        let capture = self
            .annotations
            .captures
            .iter()
            .find(|c| &c.folder == selected)?;
        Some(
            capture
                .data
                .keyframes
                .iter()
                .map(|frame| (frame.index, frame.file.clone()))
                .collect(),
        )
    }

    pub(super) fn merge_captures(
        &mut self,
        incoming: Vec<Capture>,
        unreadable_roots: &[PathBuf],
        has_errors: bool,
    ) {
        let previous = std::mem::replace(&mut self.annotations.captures, incoming);
        if has_errors {
            annotations::keep_unread(
                &mut self.annotations.captures,
                &previous,
                unreadable_roots,
                true,
            );
        }
        let open_capture = self
            .annotations
            .selected
            .as_ref()
            .and_then(|folder| previous.into_iter().find(|c| &c.folder == folder));
        if let Some(open) = open_capture
            && !self
                .annotations
                .captures
                .iter()
                .any(|c| c.folder == open.folder)
            && !annotations::source_manifest_missing(&open.folder)
        {
            self.annotations.captures.push(open);
        }
    }

    pub(in crate::ui) fn meeting_pictures(&self, meeting_id: &str) -> Vec<&Capture> {
        if !self.config.features.annotations || self.annotations.note_pictures_error.is_some() {
            return Vec::new();
        }
        let note_id = sidenote::core::note_catalog::meeting_id(meeting_id);
        self.annotations
            .note_pictures
            .pictures_of(&note_id, &self.annotations.captures)
    }

    pub(super) fn next_note_pictures_seq(&mut self) -> u64 {
        self.annotations.note_pictures_seq += 1;
        self.annotations.note_pictures_seq
    }

    pub(in crate::ui) fn sync_meeting_step_selection(&mut self) {
        if self.annotations.open || self.meeting_tab != super::meeting::Tab::Steps {
            return;
        }
        self.annotations.leave_page();
        let Some(meeting_id) = self.selected.as_deref() else {
            return;
        };
        let pictures = self.meeting_pictures(meeting_id);
        let Some(first_folder) = pictures.first().map(|c| c.folder.clone()) else {
            return;
        };
        let already_selected = self
            .annotations
            .selected
            .as_ref()
            .is_some_and(|sel| pictures.iter().any(|c| &c.folder == sel));
        if already_selected && !self.annotations.images.is_empty() {
            return;
        }
        let target = if already_selected {
            self.annotations.selected.clone().unwrap()
        } else {
            first_folder
        };
        let step = if already_selected {
            self.annotations.filmstrip_step
        } else {
            0
        };
        if let Some(index) = self
            .annotations
            .captures
            .iter()
            .position(|c| c.folder == target)
        {
            let jump = self
                .annotations
                .pending_jump
                .take()
                .filter(|_| already_selected);
            self.select_annotation(index);
            self.annotations.filmstrip_step = step;
            self.annotations.pending_jump = jump;
        }
    }

    pub(in crate::ui) fn note_pictures_status(&self) -> Option<&str> {
        self.annotations.note_pictures_error.as_deref()
    }

    #[cfg(test)]
    pub(in crate::ui) fn set_note_pictures_for_test(
        &mut self,
        links: sidenote::core::note_pictures::NotePictures,
    ) {
        self.annotations.note_pictures = links;
        self.annotations.note_pictures_error = None;
    }

    fn resolve_annotation_step(&mut self) {
        let Some(reference) = self.annotations.pending_step.clone() else {
            return;
        };
        if self.annotations.loading {
            return;
        }
        self.annotations.pending_step = None;
        if self.annotations.open {
            self.show_annotation_step(&reference);
        }
    }

    fn show_annotation_step(&mut self, reference: &AnnotationRef) {
        let Some(index) = self
            .annotations
            .captures
            .iter()
            .position(|c| c.data.id == reference.capture_id)
        else {
            self.annotations.status = "This capture is no longer on this computer.".into();
            return;
        };
        let step_index = self.annotations.captures[index]
            .data
            .keyframes
            .iter()
            .position(|frame| frame.index == reference.keyframe_index)
            .unwrap_or(0);
        if let Some(meeting_id) = self.linked_meeting_id(&reference.capture_id) {
            let meeting_id = meeting_id.to_owned();
            self.reset_navigation();
            self.selected = Some(meeting_id);
            self.switch_question_draft(
                super::ask_settings::QuestionOwner::Shared,
                self.question_owner(),
            );
            self.reload_saved();
            self.meeting_tab = super::meeting::Tab::Steps;
            self.annotations.leave_page();
            self.nav_done();
        }
        self.select_annotation(index);
        self.annotations.filmstrip_step = step_index;
        if !self.annotations.filmstrip
            && let Some(frame) = self.annotations.captures[index]
                .data
                .keyframes
                .get(self.annotations.filmstrip_step)
        {
            queue_place_jump(self, format!("{FRAME_TARGET}{}", frame.index));
        }
    }

    pub(super) fn annotation_capture_title(&self, capture_id: &str) -> Option<&str> {
        self.annotations
            .captures
            .iter()
            .find(|c| c.data.id == capture_id)
            .map(|c| c.title())
    }

    pub(in crate::ui) fn task_picture_ref(
        &self,
        task: &sidenote::core::TaskItem,
    ) -> Option<AnnotationRef> {
        if !self.config.features.annotations || !task.manual {
            return None;
        }
        let id = task.meeting_id.strip_prefix("manual/")?;
        self.tasks
            .overrides
            .manual
            .iter()
            .find(|m| m.id == id)
            .and_then(manual_picture_source)
            .and_then(|source| source.annotation_ref())
    }

    pub(in crate::ui) fn picture_link_state(
        &self,
        reference: &AnnotationRef,
    ) -> PictureLinkState<'_> {
        if let Some(capture) = self
            .annotations
            .captures
            .iter()
            .find(|c| c.data.id == reference.capture_id)
        {
            let step = capture
                .data
                .keyframes
                .iter()
                .position(|frame| frame.index == reference.keyframe_index)
                .map(|i| i + 1);
            PictureLinkState::Present {
                title: capture.title(),
                step,
            }
        } else if self.capture_folders_read() {
            PictureLinkState::Missing
        } else {
            PictureLinkState::Unknown
        }
    }

    /// Hex has reported its folders, and the last clean read covered every known one.
    fn capture_folders_read(&self) -> bool {
        let a = &self.annotations;
        a.hex_folders_known
            && a.clean_scan_roots
                .as_ref()
                .is_some_and(|read| super::refresh::same_capture_roots(read, &a.capture_roots))
    }

    pub(in crate::ui) fn unique_picture_refs(refs: Vec<AnnotationRef>) -> Vec<AnnotationRef> {
        let mut seen = std::collections::HashSet::new();
        refs.into_iter()
            .filter(|r| seen.insert((r.capture_id.clone(), r.keyframe_index)))
            .collect()
    }

    pub(in crate::ui) fn picture_link_row(
        &self,
        reference: AnnotationRef,
        key: String,
        p: Palette,
    ) -> El {
        let (title, step) = match self.picture_link_state(&reference) {
            PictureLinkState::Present { title, step } => (title.to_owned(), step),
            PictureLinkState::Unknown => ("Annotation note".to_owned(), None),
            PictureLinkState::Missing => {
                return row()
                    .key(key)
                    .w_full()
                    .min_h(row_height(Size::NAV))
                    .gap(Space::X8)
                    .items_center()
                    .px(Space::X10)
                    .mx(-Space::X10)
                    .child(
                        super::icons::draw(
                            &super::icons::ANNOTATIONS,
                            super::icons::INLINE,
                            p.faint,
                        )
                        .a11y_hidden(),
                    )
                    .child(
                        roles::SMALL
                            .line(PICTURE_MISSING_TEXT, p.soft)
                            .min_w(Space::X0)
                            .grow(1.0),
                    );
            }
        };
        let label = match step {
            Some(step) => format!("Open {title} at step {step}"),
            None => format!("Open {title}"),
        };
        let step_tag = step.map(|n| roles::META.line(format!("Step {n}"), p.faint));
        pressable(
            row()
                .w_full()
                .min_h(row_height(Size::NAV))
                .gap(Space::X8)
                .items_center()
                .px(Space::X10)
                .mx(-Space::X10)
                .radius(corner(Radius::ROW))
                .child(
                    super::icons::draw(&super::icons::ANNOTATIONS, super::icons::INLINE, p.soft)
                        .a11y_hidden(),
                )
                .child(
                    roles::SMALL
                        .line(title.clone(), p.ink)
                        .help(title)
                        .min_w(Space::X0)
                        .grow(1.0),
                )
                .children(step_tag),
        )
        .key(key)
        .label(label)
        .focus_ring(1.0, 0.0, p.line)
        .hover(p.chip)
        .focus_fill(p.chip)
        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
            s.open_annotation_step(reference.clone());
        })
    }

    pub fn open_annotations(&mut self) {
        if !self.config.features.annotations {
            return;
        }
        let timing = super::Operation::new(super::TimedAction::Annotations);
        self.go_home();
        self.annotations.response_time = timing.defer();
        self.annotations.open = true;
        self.annotations.leave_notebook();
        self.load_notebooks();
        self.annotations.selected = None;
        self.annotations.review = None;
        self.annotations.images.clear();
        self.load_annotation_options();
        self.refresh_annotations();
        self.nav_done();
        if !self.annotations.loading {
            super::response_time::ready(std::mem::take(&mut self.annotations.response_time));
        }
    }

    /// Hex lists only recent captures, so a folder missing from its reply stays known.
    fn learn_capture_roots(&mut self, reported: Vec<PathBuf>) {
        self.annotations.hex_folders_known = true;
        let known = &self.annotations.capture_roots;
        let roots = annotations::merge_roots(known.clone(), reported);
        if let Some(roots) = super::refresh::capture_roots_change(known, roots) {
            self.annotations.capture_roots = roots.clone();
            if let Some(handle) = &self.scan_tx {
                handle.update_capture_roots(roots);
            }
        }
    }

    pub(super) fn discover_capture_roots(&self) {
        if !self.config.features.annotations
            || self.scan_tx.is_none()
            || rune::tooling::headless_run().is_some()
        {
            return;
        }
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let Ok(listed) = HexEngine::new().annotation_bundles() else {
                return;
            };
            let roots = annotations::discovered_roots(Some(listed));
            let _ = sender.send(Event::Annotations(Msg::CaptureRoots(roots)));
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    pub fn refresh_annotations(&mut self) {
        if !self.config.features.annotations
            || self.annotations.loading
            || (self.annotations.busy && self.annotations.selected.is_none())
            || self.annotations.review.is_some()
            || rune::tooling::headless_run().is_some()
        {
            return;
        }
        self.annotations.loading = true;
        #[cfg(test)]
        if SKIP_REFRESH_SPAWN.get() {
            return;
        }
        let seq = self.next_note_pictures_seq();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone();
        let links_root = self.store.root.clone();
        let known = self.annotations.capture_roots.clone();
        std::thread::spawn(move || {
            let note_pictures = sidenote::core::note_pictures::NotePicturesStore::new(links_root)
                .load()
                .map_err(|_| note_links::NOTE_PICTURES_READ_ERROR.to_owned());
            let engine = HexEngine::new();
            let listed = engine.annotation_bundles().ok();
            let discovered = listed.is_some();
            let roots = annotations::merge_roots(annotations::discovered_roots(listed), known);
            let scan = if roots.is_empty() {
                Scan {
                    errors: vec![CAPTURES_FOLDER_MISSING.into()],
                    ..Scan::default()
                }
            } else {
                annotations::scan_roots(&roots)
            };
            let settings = engine.settings_list().unwrap_or_default();
            let (shortcut, disabled) = hex_hints(&settings);
            let can_record = hex_program().is_ok();
            let _ = sender.send(Event::Annotations(Msg::NotePictures {
                seq,
                result: note_pictures,
            }));
            let _ = sender.send(Event::Annotations(Msg::Scanned {
                scan,
                roots: discovered.then_some(roots),
                shortcut,
                disabled,
                can_record,
            }));
            if let Some(wake) = wake {
                wake();
            }
        });
    }
    pub(super) fn select_annotation_key(&mut self, key: &str) {
        let Some(index) = self
            .annotations
            .captures
            .iter()
            .position(|capture| media::capture_key(capture) == key)
        else {
            return;
        };
        self.select_annotation(index);
    }

    pub(super) fn enter_annotations_from_notes(&mut self) {
        self.go_home();
        self.annotations.open = true;
        self.annotations.leave_notebook();
        self.annotations.captures = self.note_catalog_sources.captures().to_vec();
        self.load_notebooks();
        self.load_annotation_options();
        self.refresh_annotation_thumbnails();
    }

    pub(super) fn select_annotation(&mut self, index: usize) {
        let Some(capture) = self.annotations.captures.get(index).cloned() else {
            return;
        };
        self.cancel_annotation_note();
        if self.annotations.status == SOURCE_UNAVAILABLE || !self.annotations.open {
            self.annotations.status.clear();
        }
        self.annotations.copy_ready = None;
        self.annotations.review = None;
        self.annotations.approved = None;
        self.annotations.note = None;
        self.annotations.drafts.clear();
        self.annotations.note_open = false;
        self.annotations.pictures.note = None;
        self.annotations.pictures.preview = None;
        self.annotations.preview = None;
        self.annotations.preview_images.clear();
        self.annotations.selection = Arc::new(());
        let selection = self.annotations.selection.clone();
        self.annotations.note_images.clear();
        self.annotations.last_review = None;
        self.annotations.source_fingerprint = None;
        self.annotations.review_source = None;
        self.annotations.editing.clear();
        self.annotations.selected = Some(capture.folder.clone());
        self.annotations.transcript = false;
        self.annotations.filmstrip_step = 0;
        self.annotations.pending_jump = None;
        self.annotations.menu_open = false;
        self.annotations.images.clear();
        let sender = self.events_tx.clone();
        let wake = self.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        let root = self.store.root.clone();
        std::thread::spawn(move || {
            let fingerprint = media::source_fingerprint(&capture).ok();
            let images = images(&capture, wake.clone(), false);
            let fingerprint = fingerprint
                .filter(|f| media::source_fingerprint(&capture).ok().as_ref() == Some(f));
            let _ = sender.send(Event::Annotations(Msg::Images {
                selection: selection.clone(),
                folder: capture.folder.clone(),
                images,
                fingerprint,
            }));
            if let Ok(Some((approved, note))) = load_note(&root, &capture) {
                let _ = sender.send(Event::Annotations(Msg::Loaded {
                    selection,
                    folder: capture.folder,
                    approved,
                    note,
                }));
            }
            wake();
        });
    }
    pub fn apply_annotations(&mut self, msg: Msg) {
        match msg {
            Msg::PicturesReady => self.apply_pictures(),
            Msg::NotebookDelta { id, text } if self.annotation_job_current(id) => {
                self.annotations.stream = text
            }
            Msg::NotebookReady {
                id,
                book_id,
                revision,
                result,
            } if self.annotation_job_current(id) => {
                self.apply_notebook_ready(book_id, revision, result)
            }
            Msg::NotebookDelta { .. } | Msg::NotebookReady { .. } => {}
            Msg::NotebookImages {
                book_id,
                seq,
                result,
            } if self.annotations.notebooks.selected.as_deref() == Some(book_id.as_str())
                && seq == self.annotations.notebooks.images_seq =>
            {
                self.annotations.pictures.book_validation =
                    Some(result.as_ref().map(|_| ()).map_err(Clone::clone));
                match result {
                    Ok(images) => self.annotations.notebooks.images = images,
                    Err(e) => self.annotations.status = e,
                }
            }
            Msg::NotebookImages { .. } => {}
            Msg::Thumbnails(images) => self.annotations.thumbnails = images,
            Msg::CaptureRoots(roots) => self.learn_capture_roots(roots),
            Msg::Scanned {
                scan,
                roots,
                shortcut,
                disabled,
                can_record,
            } => {
                let timing = std::mem::take(&mut self.annotations.response_time);
                let clean_roots = roots.clone().filter(|_| scan.errors.is_empty());
                if let Some(roots) = roots {
                    self.learn_capture_roots(roots);
                }
                if !self.annotations.open {
                    super::response_time::superseded(timing);
                } else if !scan.errors.is_empty() {
                    super::response_time::failed(timing);
                } else {
                    super::response_time::ready(timing);
                }
                self.merge_captures(
                    scan.captures,
                    &scan.unreadable_roots,
                    !scan.errors.is_empty(),
                );
                self.annotations.errors = scan.errors;
                self.annotations.clean_scan_roots = clean_roots;
                if self.annotations.errors.is_empty() {
                    prune_capture_places(&self.annotations.places, &self.annotations.captures);
                    self.check_note_link_arrival(self.annotations.captures.clone());
                }
                self.annotations.shortcut = shortcut;
                self.annotations.disabled = disabled;
                self.annotations.can_record = can_record;
                self.annotations.loading = false;
                self.refresh_annotation_thumbnails();
                if let Some(folder) = self.annotations.selected.as_ref()
                    && self.annotations.errors.is_empty()
                    && !self
                        .annotations
                        .captures
                        .iter()
                        .any(|c| &c.folder == folder)
                    && annotations::source_manifest_missing(folder)
                {
                    self.cancel_annotation_note();
                    self.annotations.selected = None;
                    self.annotations.images.clear();
                    self.annotations.review = None;
                    self.annotations.note_open = false;
                    self.annotations.notebooks.pending = None;
                    self.annotations.status = SOURCE_UNAVAILABLE.into();
                }
                self.resolve_annotation_step();
                self.sync_meeting_step_selection();
            }
            Msg::Images {
                selection,
                folder,
                images,
                fingerprint,
            } if self.annotations.selected.as_ref() == Some(&folder)
                && Arc::ptr_eq(&selection, &self.annotations.selection) =>
            {
                self.annotations.images = images;
                self.annotations.source_fingerprint = fingerprint;
                if self.annotations.notebooks.pending.is_some()
                    && self.annotations.review.is_none()
                    && self.annotations.source_fingerprint.is_some()
                {
                    self.review_annotation();
                }
            }
            Msg::Images { .. } => {}
            Msg::NoteLinks(reply) => self.apply_note_link_reply(reply),
            Msg::Video(reply) => self.apply_video_reply(reply),
            Msg::MoveNote(picker, reply) => self.apply_move_note_reply(picker, reply),
            Msg::NotePictures { seq, result } => {
                if seq < self.annotations.note_pictures_applied {
                    self.set_note_links_loaded(false);
                    return;
                }
                self.annotations.note_pictures_applied = seq;
                self.set_note_links_loaded(result.is_ok());
                match result {
                    Ok(links) => {
                        self.annotations.note_pictures = links;
                        self.annotations.note_pictures_error = None;
                        self.clear_note_link_notice(note_links::NOTE_PICTURES_READ_ERROR);
                        if self.annotations.status == note_links::NOTE_PICTURES_READ_ERROR {
                            self.annotations.status.clear();
                        }
                        self.sync_meeting_step_selection();
                        self.refresh_list();
                    }
                    Err(error) => {
                        self.annotations.note_pictures = Default::default();
                        self.annotations.status = error.clone();
                        self.note_link_notice(&error);
                        self.annotations.note_pictures_error = Some(error);
                        self.refresh_list();
                    }
                }
            }
            Msg::CaptureStatus(reply) => self.apply_capture_reply(reply, std::time::Instant::now()),
            Msg::Recording(result) => {
                self.annotations.record_busy = false;
                self.annotations.capture.started(result.is_ok());
                self.annotations.status = match result {
                    Ok(()) => "Recording in Hex. Stop it in Hex, then refresh Annotations.".into(),
                    Err(e) => e,
                };
            }
            Msg::Approved { id, approved } if self.annotation_job_current(id) => {
                self.annotations.status =
                    if generation::uses_frame_drafts(approved.approval.frames.len()) {
                        "Writing frame drafts...".into()
                    } else {
                        "Writing the annotation note...".into()
                    };
                self.annotations.approved = Some(approved);
                self.load_annotation_note_images();
            }
            Msg::Progress { id, progress } if self.annotation_job_current(id) => match progress {
                Progress::Frame { index, draft, .. } => {
                    self.annotations.drafts.insert(index, draft);
                    let ready = self.annotations.drafts.len();
                    let total = self
                        .annotations
                        .approved
                        .as_ref()
                        .map_or(ready, |a| a.approval.frames.len());
                    self.annotations.status = if ready < total {
                        format!("{ready} of {total} frame drafts ready.")
                    } else {
                        format!(
                            "{ready} of {total} frame drafts ready. Writing the annotation note..."
                        )
                    };
                }
                Progress::NoteDelta(text) => self.annotations.stream = text,
                Progress::Final { note, .. } => {
                    self.annotations.note = Some(note);
                    self.annotations.busy = false;
                    self.annotations.status = "Annotation note saved on this PC.".into();
                    if let Some(a) = &self.annotations.approved
                        && save_latest(&self.store.root, a).is_err()
                    {
                        self.annotations.status="The note is saved, but Sidenote could not save its capture link. Save your edits to try again.".into();
                    }
                    self.annotations.note_open = true;
                    self.refresh_annotation_thumbnails();
                    if self.annotations.notebooks.pending.is_some() {
                        self.continue_notebook();
                    }
                }
            },
            Msg::Finished { id, result } if self.annotation_job_current(id) => {
                self.annotations.busy = false;
                if let Err(error) = result {
                    self.annotations.status = error;
                }
            }
            Msg::StepPicture {
                nonce,
                folder,
                result,
            } if self.annotations.copy_busy == Some(nonce) => {
                self.annotations.copy_busy = None;
                let showing = self.capture_showing(&folder);
                match result {
                    Ok(image) if showing => {
                        self.annotations.copy_ready = Some((nonce, image));
                    }
                    Ok(_) => {}
                    Err(error) => self.annotations.status = error,
                }
            }
            Msg::StepPicture { .. } => {}
            Msg::Loaded {
                selection,
                folder,
                approved,
                note,
            } if self.annotations.selected.as_ref() == Some(&folder)
                && !self.annotations.busy
                && Arc::ptr_eq(&selection, &self.annotations.selection)
                && self.annotations.approved.is_none()
                && self.annotations.note.is_none()
                && self.annotations.editing.is_empty() =>
            {
                self.annotations.approved = Some(approved);
                self.annotations.note = Some(note);
                self.load_annotation_note_images();
            }
            Msg::Approved { .. }
            | Msg::Progress { .. }
            | Msg::Finished { .. }
            | Msg::Loaded { .. } => {}
        }
    }
}

pub fn on_key(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if move_note::on_key(s, e, tx) {
        return true;
    }
    if e.key == Key::Escape {
        if s.annotations.notebooks.picker.take().is_some() {
            return true;
        }
        if s.annotations.review.take().is_some() {
            if let Some(id) = s.annotations.notebooks.pending.take() {
                s.open_notebook(&id);
            }
            return true;
        }
        if s.annotations.note_open {
            s.cancel_annotation_note();
            s.annotations.note_open = false;
            return true;
        }
        s.cancel_annotation_note();
        if s.annotations.selected.take().is_none() {
            s.go_home();
        }
        s.annotations.images.clear();
        return true;
    }
    filmstrip::on_key(s, e, tx)
}
fn date(c: &Capture) -> String {
    chrono::DateTime::from_timestamp_millis(c.data.created_at_ms)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d %b %Y, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "Date unavailable".into())
}
fn time(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
fn facts(c: &Capture, p: Palette) -> El {
    roles::meta_line(
        &[
            date(c),
            time(c.data.duration_ms as f64 / 1000.0),
            format!("{} words", c.word_count()),
            format!("{} marks", c.data.marks.len()),
        ],
        p,
    )
}
fn number(n: usize, p: Palette) -> El {
    col()
        .w(24.0)
        .h(24.0)
        .center()
        .radius(12.0)
        .fill(p.ink)
        .child(roles::CAPTION.line(n.to_string(), p.card))
}
fn words_text(words: &[&Word]) -> String {
    words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
fn callout(c: &Capture, n: usize, mark: &Mark, p: Palette) -> El {
    let words = c.words_for_mark(mark);
    let description = mark
        .description
        .as_deref()
        .filter(|d| !d.is_empty())
        .unwrap_or("Mark without a description");
    let mut content = col().w_full().min_w(0.0).gap(7.0).child(
        row()
            .gap(8.0)
            .items_center()
            .child(mark_badge(n, MARK_BADGE_LARGE))
            .child(roles::NAME.wrap(description, p.ink).grow(1.0).min_w(0.0)),
    );
    if let (Some(first), Some(last)) = (words.first(), words.last()) {
        content = content
            .child(roles::META.wrap(
                format!("Words nearby, {} to {}", time(first.t0), time(last.t1)),
                p.faint,
            ))
            .child(
                roles::SMALL
                    .wrap(words_text(&words), p.ink)
                    .selectable(true),
            );
    } else {
        content = content.child(roles::SMALL.wrap("No timed words near this mark.", p.soft));
    }
    content
        .key(format!("annotation-callout-{n}"))
        .padding(12.0)
        .radius(corner(8.0))
        .border(1.0, p.line)
        .fill(p.card)
}
fn step_excerpt<'a>(c: &Capture, mark: &'a Mark) -> Option<(&'a str, String)> {
    let heading = mark.description.as_deref()?.trim();
    if heading.is_empty() {
        return None;
    }
    let words = c.words_for_mark(mark);
    let ends_sentence = |word: &Word| {
        word.text
            .trim()
            .trim_end_matches(['"', '\'', ')', '”', '’'])
            .ends_with(['.', '?', '!', '。', '？', '！'])
    };
    let timed = &c.data.transcript.words;
    let first = *words.first()?;
    let start = timed.iter().position(|word| std::ptr::eq(word, first))?;
    let before = &timed[..start];
    let sentence_start = before.iter().rposition(ends_sentence).map_or(0, |i| i + 1);
    let excerpt = before[sentence_start..]
        .iter()
        .chain(words)
        .scan(0, |sentences, word| {
            if *sentences == 2 {
                return None;
            }
            *sentences += usize::from(ends_sentence(word));
            Some(word.text.trim())
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!excerpt.is_empty()).then_some((heading, excerpt))
}
fn mark_badge(n: usize, size: f32) -> El {
    let role = if size >= MARK_BADGE_LARGE {
        roles::CAPTION
    } else {
        roles::META.bold()
    };
    col()
        .size(size, size)
        .center()
        .radius(size / 2.0)
        .fill(MARK_OUTLINE)
        .border(1.5, MARK_EDGE)
        .child(role.line(n.to_string(), MARK_EDGE))
        .label(format!("Mark {n}"))
}

#[derive(Clone, Copy)]
struct ImageRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Copy)]
struct FrameStyle {
    width: f32,
    radius: f32,
    selected: bool,
    blocks: bool,
}

fn draw_marks(
    c: &Capture,
    frame: &Keyframe,
    rect: ImageRect,
    compact: bool,
    key_prefix: &str,
) -> Vec<El> {
    let badge_size = if compact {
        MARK_BADGE_SMALL
    } else {
        MARK_BADGE_LARGE
    };
    let half = badge_size / 2.0;
    let mut overlays = Vec::new();
    for (i, mark) in c.data.marks.iter().enumerate() {
        if !c
            .frame_for_mark(mark)
            .is_some_and(|f| f.index == frame.index)
        {
            continue;
        }
        if let Some([x, y, w, h]) = mark.box_norm.filter(|b| b.iter().all(|n| n.is_finite())) {
            let x = x.clamp(0.0, 1.0);
            let y = y.clamp(0.0, 1.0);
            let bx = rect.x + x * rect.w;
            let by = rect.y + y * rect.h;
            let bw = w.clamp(0.0, 1.0 - x) * rect.w;
            let bh = h.clamp(0.0, 1.0 - y) * rect.h;
            let outline = el()
                .key(format!("{key_prefix}-box-{}", i + 1))
                .absolute(bx, by)
                .w(bw)
                .h(bh)
                .border(1.5, MARK_EDGE)
                .radius(4.0)
                .child(
                    el().key(format!("{key_prefix}-box-inner-{}", i + 1))
                        .absolute(1.5, 1.5)
                        .w((bw - 3.0).max(0.0))
                        .h((bh - 3.0).max(0.0))
                        .border(1.5, MARK_OUTLINE)
                        .radius(2.5),
                );
            let badge = mark_badge(i + 1, badge_size)
                .key(format!("{key_prefix}-badge-{}", i + 1))
                .absolute(
                    (bx - half).clamp(rect.x, rect.x + (rect.w - badge_size).max(0.0)),
                    (by - half).clamp(rect.y, rect.y + (rect.h - badge_size).max(0.0)),
                );
            overlays.push(outline);
            overlays.push(badge);
        }
    }
    overlays
}

fn frame_image(
    s: &State,
    c: &Capture,
    index: usize,
    frame: &Keyframe,
    style: FrameStyle,
    p: Palette,
) -> El {
    let width = style.width;
    let unavailable = "Frame image unavailable";
    let loading = || {
        let row = loading_state("Loading frame image...", s, p)
            .role("status")
            .padding(20.0)
            .w(width);
        if style.blocks {
            row.live_region(rune::LiveRegion::Off)
        } else {
            row
        }
    };
    if s.annotations.selected.as_ref() != Some(&c.folder) {
        return loading();
    }
    let (image, [w, h]) = match s.annotations.images.get(index) {
        Some(Ok(image)) => {
            if image.error().is_some() {
                return error_state(unavailable, "Could not decode this frame image.", None, p)
                    .w(width);
            }
            let Some(size) = image.size() else {
                return loading();
            };
            (image, size)
        }
        Some(Err(error)) => return error_state(unavailable, error, None, p).w(width),
        None => return loading(),
    };
    let height = width * h as f32 / w as f32;
    let mut canvas = el()
        .key(format!("annotation-image-{}", frame.index))
        .w(width)
        .h(height)
        .pixels(image.pixels())
        .clip_rounded(corner(style.radius))
        .role("img")
        .label(format!(
            "{}: {}",
            c.app(),
            frame.reason.as_deref().unwrap_or("Capture frame")
        ));
    let rect = ImageRect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
    };
    for overlay in draw_marks(c, frame, rect, width < BLOCK_IMAGE_WIDTH, "annotation") {
        canvas = canvas.child(overlay);
    }
    if style.selected {
        let inset = filmstrip::RING_WIDTH + filmstrip::RING_OFFSET;
        col().child(canvas).child(
            el().absolute(-inset, -inset)
                .size(width + 2.0 * inset, height + 2.0 * inset)
                .radius(corner(style.radius) + inset)
                .border(filmstrip::RING_WIDTH, p.ink),
        )
    } else {
        canvas
    }
}
fn capture_menu(s: &State, c: &Capture, p: Palette, layer: &mut Vec<El>) -> El {
    let write_key = media::capture_key(c);
    let note_key = write_key.clone();
    let picker_key = write_key.clone();
    let move_capture = c.clone();
    let transcript_key = write_key.clone();
    let trigger = super::widgets::icon_button(
        &super::icons::MORE,
        "Capture actions",
        "annotation-actions-button",
        super::widgets::ButtonRole::Ghost,
        p,
    )
    .size(28.0, 28.0)
    .px(6.0)
    .on_press(|s: &mut State| s.annotations.menu_open = !s.annotations.menu_open);
    let folder = c.folder.clone();
    let mut menu = Menu::new("annotation-actions")
        .trigger(trigger)
        .open(s.annotations.menu_open)
        .placement(Placement::BottomEnd)
        .on_close(|s: &mut State| s.annotations.menu_open = false)
        .item(MenuItem::new("Write note").on_select(move |s: &mut State| {
            remember_capture_opener(s, &write_key, "annotation-actions-button");
            s.annotations.menu_open = false;
            s.review_annotation();
        }));
    if s.annotations.note.is_some() {
        menu = menu.item(
            MenuItem::new("Open annotation note").on_select(move |s: &mut State| {
                remember_capture_opener(s, &note_key, "annotation-actions-button");
                s.annotations.menu_open = false;
                s.annotations.note_open = true;
            }),
        );
    }
    menu.item(
        MenuItem::new("Add to notebook").on_select(move |s: &mut State| {
            remember_capture_opener(s, &picker_key, "annotation-actions-button");
            s.annotations.menu_open = false;
            s.choose_notebook_for_capture();
        }),
    )
    .item(
        MenuItem::new("Move to another note").on_select(move |s: &mut State| {
            s.annotations.menu_open = false;
            s.open_move_note_picker(&move_capture, "annotation-actions-button");
        }),
    )
    .item(MenuItem::new("Files").on_select(move |s: &mut State| {
        s.annotations.menu_open = false;
        if rune::tooling::headless_run().is_none()
            && sidenote::platform::open_folder(&folder).is_err()
        {
            s.annotations
                .errors
                .push("Could not open the capture folder.".into());
        }
    }))
    .item(
        MenuItem::new(if s.annotations.transcript {
            "Back to steps"
        } else {
            "Transcript"
        })
        .on_select(move |s: &mut State| {
            remember_capture_opener(s, &transcript_key, "annotation-actions-button");
            s.annotations.menu_open = false;
            s.annotations.transcript = !s.annotations.transcript;
        }),
    )
    .build(&theme::kit(&p), layer)
}

const MAX_TYPED_NOTE_CHARS: usize = 4000;
const MAX_REASON_CHARS: usize = 400;
const MAX_SOURCE_CHARS: usize = 64;

#[cfg(test)]
thread_local! {
    static SKIP_REFRESH_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn bounded_text(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{taken}..."))
    } else {
        Some(taken)
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn capture_source(c: &Capture) -> Option<String> {
    if let Some(name) = c
        .data
        .device
        .as_ref()
        .and_then(|d| d.name.as_deref())
        .and_then(|n| bounded_text(n, MAX_SOURCE_CHARS))
    {
        return Some(one_line(&name));
    }
    let raw = c
        .data
        .source
        .as_deref()
        .and_then(|s| bounded_text(s, MAX_SOURCE_CHARS))?;
    let label = match raw.to_ascii_lowercase().as_str() {
        "iphone" => "iPhone",
        "ipad" => "iPad",
        "mac" | "macos" => "Mac",
        "windows" => "Windows",
        "linux" => "Linux",
        "android" => "Android",
        "web" => "Web",
        _ => return Some(one_line(&raw)),
    };
    Some(label.into())
}

fn missing_transcript_message(missing: Option<&annotations::MissingTranscript>) -> String {
    let Some(missing) = missing else {
        return "This capture has no transcript yet.".into();
    };
    let base = missing
        .reason
        .as_deref()
        .and_then(|reason| bounded_text(reason, MAX_REASON_CHARS))
        .map(|s| one_line(&s))
        .unwrap_or_else(|| "This capture has no transcript yet.".into());
    if missing.retry == Some(true) {
        let sep = if base.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        format!("{base}{sep} Hex can try again.")
    } else {
        base
    }
}

fn typed_note_section(c: &Capture, p: Palette) -> Option<El> {
    let note = c
        .data
        .note
        .as_deref()
        .and_then(|text| bounded_text(text, MAX_TYPED_NOTE_CHARS))?;
    Some(
        col()
            .w_full()
            .gap(Space::X6)
            .key("annotation-typed-note")
            .child(roles::GROUP.wrap("Your notes", p.soft))
            .child(
                roles::READ
                    .wrap(note, p.ink)
                    .key("annotation-typed-note-body")
                    .selectable(true),
            ),
    )
}

const TRANSCRIPT_CHUNK: usize = 28;

fn close_capture_to_notes(s: &mut State, tx: &mut rune::Tx) {
    s.cancel_annotation_note();
    s.annotations.selected = None;
    s.annotations.menu_open = false;
    s.annotations.images.clear();
    s.annotations.review = None;
    s.annotations.note_open = false;
    s.meeting_return = None;
    s.back_to_notes(tx);
}

pub(in crate::ui) fn view_switch_for(s: &State, capture_key: &str, p: Palette) -> El {
    if s.annotations.transcript {
        let capture_key = capture_key.to_owned();
        super::widgets::quiet_button("Back to steps", "annotation-steps", p).on_press(
            move |s: &mut State, tx: &mut rune::Tx| {
                remember_opener(
                    s,
                    capture_view_place(&capture_key, "transcript"),
                    "annotation-steps",
                );
                s.annotations.transcript = false;
                if !s.annotations.open {
                    focus_opener(s, &capture_view_place(&capture_key, capture_view(s)), tx);
                }
            },
        )
    } else {
        filmstrip::view_switch(s, capture_key, p)
    }
}

fn transcript_view(c: &Capture, p: Palette) -> El {
    let transcript = &c.data.transcript;
    let mut text = col()
        .w_full()
        .gap(16.0)
        .key("annotation-transcript")
        .role("region")
        .label("Capture transcript");
    if !transcript.words.is_empty() {
        for (i, chunk) in transcript.words.chunks(TRANSCRIPT_CHUNK).enumerate() {
            text = text.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .key(format!("annotation-transcript-part-{i}"))
                    .child(roles::META.wrap(time(chunk[0].t0), p.faint))
                    .child(
                        roles::READ
                            .wrap(
                                chunk
                                    .iter()
                                    .map(|w| w.text.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" "),
                                p.ink,
                            )
                            .key(format!("annotation-transcript-words-{i}"))
                            .selectable(true),
                    ),
            );
        }
    } else if !transcript.text.trim().is_empty() {
        text = text.child(roles::READ.wrap(&transcript.text, p.ink).selectable(true));
    } else if !transcript.segments.is_empty() {
        for segment in &transcript.segments {
            text = text.child(roles::READ.wrap(&segment.text, p.ink).selectable(true));
        }
    } else {
        text = text.child(
            roles::SMALL
                .wrap(
                    missing_transcript_message(transcript.missing.as_ref()),
                    p.soft,
                )
                .key("annotation-transcript-missing"),
        );
    }
    text
}

pub(in crate::ui) fn step_on_key(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    filmstrip::on_key(s, e, tx)
}

pub(in crate::ui) fn capture_key_of(c: &Capture) -> String {
    media::capture_key(c)
}

pub(in crate::ui) fn selected_capture_for<'a>(
    s: &State,
    captures: &[&'a Capture],
) -> Option<&'a Capture> {
    captures
        .iter()
        .copied()
        .find(|c| Some(&c.folder) == s.annotations.selected.as_ref())
        .or_else(|| captures.first().copied())
}

pub(in crate::ui) fn capture_picker(s: &State, captures: &[&Capture], p: Palette) -> Option<El> {
    if captures.len() <= 1 {
        return None;
    }
    let active = selected_capture_for(s, captures).map(|c| &c.folder);
    let total = captures.len();
    let mut strip = row()
        .key("meeting-capture-picker")
        .w_full()
        .flex_wrap()
        .gap(Space::X6);
    for (i, capture) in captures.iter().enumerate() {
        let selected = active == Some(&capture.folder);
        let key = media::capture_key(capture);
        let title = bounded_text(capture.title(), MAX_SOURCE_CHARS)
            .map(|t| one_line(&t))
            .unwrap_or_else(|| format!("Capture {}", i + 1));
        let label = format!("Capture {} of {total}, {title}", i + 1);
        let chip = super::widgets::quiet_button(&title, &format!("{PICK_KEY}{key}"), p)
            .label(label)
            .checked(selected)
            .fill(if selected { p.sel } else { Color::TRANSPARENT })
            .on_press(move |s: &mut State| {
                s.select_annotation_key(&key);
            });
        strip = strip.child(chip);
    }
    Some(strip)
}

/// Renders the Filmstrip or Blocks steps view for the selected capture.
pub(in crate::ui) fn steps_view(
    s: &State,
    c: &Capture,
    width: f32,
    p: Palette,
    show_typed_notes: bool,
) -> El {
    const STEP_GAP: f32 = 14.0;
    let mut body = if s.annotations.transcript {
        col()
            .w_full()
            .child(hex::settings::panel(p).child(transcript_view(c, p).padding(18.0)))
    } else {
        let steps = c.data.keyframes.len();
        let mut body = col().w_full().gap(STEP_GAP).children(video::rows(s, p));
        if show_typed_notes && let Some(note) = typed_note_section(c, p) {
            body = body.child(note);
        }
        if s.annotations.filmstrip && steps > 0 {
            body = body.child(filmstrip::view(s, c, width, p));
        } else {
            body = blocks(s, c, width, p, body);
        }
        if steps == 0 {
            let empty = c
                .data
                .no_screen
                .as_deref()
                .and_then(|reason| bounded_text(reason, MAX_REASON_CHARS))
                .map(|s| one_line(&s))
                .unwrap_or_else(|| "This capture has no keyframes yet.".into());
            body = body.child(roles::SMALL.wrap(empty, p.soft).key("annotation-no-screen"));
        }
        let missing: Vec<_> = c
            .data
            .marks
            .iter()
            .enumerate()
            .filter(|(_, m)| c.frame_for_mark(m).is_none())
            .collect();
        if !missing.is_empty() {
            body = body.child(roles::GROUP.wrap("Marks without a matching frame", p.soft));
            for (i, mark) in missing {
                body = body.child(callout(c, i + 1, mark, p));
            }
        }
        body
    };
    if !s.annotations.open {
        body = body
            .children(copy_ready_mount(s))
            .children(status_line(s, p))
            .children(pending_jump_marker(s));
    }
    body
}

fn capture_page(s: &State, c: &Capture, width: f32, p: Palette, layer: &mut Vec<El>) -> El {
    const CAPTURE_GAP: f32 = 14.0;
    let capture_key = media::capture_key(c);
    if s.annotations.busy || s.annotations.note_open || s.annotations.review.is_some() {
        let page = col().w_full().gap(CAPTURE_GAP).child(
            crate::ui::widgets::action("Back to Notes", p)
                .key("annotations-back")
                .self_start()
                .on_press(close_capture_to_notes),
        );
        if s.annotations.busy || s.annotations.note_open {
            return note_page(s, width, p, page);
        }
        let title = text(c.title()).max_lines(2).help(c.title());
        let header = screen_header(
            title,
            Some(
                col()
                    .gap(4.0)
                    .child(roles::GROUP.wrap(c.app(), p.soft))
                    .child(facts(c, p)),
            ),
            Vec::new(),
            p,
        );
        return review_page(s, c, width, p, page, header);
    }
    let back = crate::ui::kit::icon_button::back_button("Back to Notes", p)
        .key("annotations-back")
        .on_press(close_capture_to_notes);
    let frame = super::meeting::MeetingFrame::new(s);
    let tabs = view_switch_for(s, &capture_key, p);
    let mut fact_parts = vec![date(c), c.app().to_owned()];
    if let Some(source) = capture_source(c) {
        fact_parts.push(source);
    }
    let header = super::meeting::note_frame::NoteFrame {
        key_prefix: "annotation",
        title: c.title(),
        back,
        title_action: capture_menu(s, c, p, layer),
        align_action_to_top: frame.phone,
        back_overhang: frame.back_overhang,
        reading_rhythm: true,
        gutter: 0.0,
        facts: vec![roles::meta_line(&fact_parts, p)],
        tabs,
        sections: None,
        status: None,
    }
    .build(p);
    if s.annotations.transcript {
        return col()
            .w_full()
            .child(header)
            .child(hex::settings::panel(p).child(transcript_view(c, p).padding(18.0)));
    }
    let mut body = col().w_full().gap(CAPTURE_GAP);
    if let Some(note) = typed_note_section(c, p) {
        body = body.child(note);
    }
    body = body.child(steps_view(s, c, width, p, false));
    col().w_full().child(header).child(body)
}
fn blocks(s: &State, c: &Capture, width: f32, p: Palette, mut page: El) -> El {
    let side_by_side = width >= BLOCK_SIDE_BY_SIDE_MIN;
    let image_width = width.min(BLOCK_IMAGE_WIDTH);
    if c.data
        .keyframes
        .iter()
        .enumerate()
        .any(|(index, _)| match s.annotations.images.get(index) {
            None => true,
            Some(Ok(image)) => image.error().is_none() && image.size().is_none(),
            Some(Err(_)) => false,
        })
    {
        page = page.child(
            el().key("annotation-frames-loading")
                .absolute(0.0, 0.0)
                .role("status")
                .label("Loading frame images...")
                .live_region(rune::LiveRegion::Polite),
        );
    }
    let selected_step = s
        .annotations
        .filmstrip_step
        .min(c.data.keyframes.len().saturating_sub(1));
    for (index, frame) in c.data.keyframes.iter().enumerate() {
        let selected = index == selected_step;
        let details = step_details(s, c, index, frame, p, false);
        let visual = pressable(frame_image(
            s,
            c,
            index,
            frame,
            FrameStyle {
                width: image_width,
                radius: BLOCK_IMAGE_RADIUS,
                selected,
                blocks: true,
            },
            p,
        ))
        .label(format!("Step {}", index + 1))
        .checked(selected)
        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
            s.annotations.filmstrip_step = index;
        });
        let body = if side_by_side {
            row()
                .items_center()
                .gap(BLOCK_GAP)
                .child(visual)
                .child(details)
        } else {
            col()
                .gap(crate::ui::kit::tokens::Space::X12)
                .child(visual)
                .child(details)
        };
        page = page.child(
            col()
                .w_full()
                .key(format!("{FRAME_TARGET}{}", frame.index))
                .pb(BLOCK_ROW_GAP)
                .child(body.w_full()),
        );
    }
    page
}

fn step_mark_text(c: &Capture, frame: &Keyframe) -> Option<(String, String)> {
    for mark in &c.data.marks {
        if !c
            .frame_for_mark(mark)
            .is_some_and(|mark_frame| mark_frame.index == frame.index)
        {
            continue;
        }
        if let Some((heading, excerpt)) = step_excerpt(c, mark) {
            return Some((heading.into(), excerpt));
        }
        let Some(heading) = mark.description.as_deref().map(str::trim) else {
            continue;
        };
        if !heading.is_empty() {
            return Some((heading.into(), String::new()));
        }
    }
    None
}

fn step_fallback_title(c: &Capture, step: usize) -> String {
    format!("Step {step} of {}", c.title())
}

fn step_task_title(c: &Capture, step: usize, frame: &Keyframe) -> String {
    step_mark_text(c, frame)
        .map(|(heading, _)| heading)
        .unwrap_or_else(|| step_fallback_title(c, step))
}

fn step_memory_text(c: &Capture, step: usize, frame: &Keyframe) -> String {
    match step_mark_text(c, frame) {
        Some((heading, excerpt)) if !excerpt.is_empty() => format!("{heading}: {excerpt}"),
        Some((heading, _)) => heading,
        None => step_fallback_title(c, step),
    }
}

fn step_actions(s: &State, c: &Capture, index: usize, frame: &Keyframe, p: Palette) -> El {
    let features = &s.config.features;
    let step = index + 1;
    let frame_index = frame.index;
    let task_folder = c.folder.clone();
    let memory_folder = c.folder.clone();
    let copy_folder = c.folder.clone();
    let action = |icon: &'static rune::Icon, label: &'static str, key: String| {
        icon_button(icon, label, &key, ButtonRole::Ghost, p)
            .size(Size::NAV, Size::NAV)
            .radius(Radius::ROW)
    };
    row()
        .gap(Space::X4)
        .items_center()
        .children(features.tasks.then(|| {
            action(
                &super::icons::TASKS,
                "Make a task",
                format!("annotation-step-{step}-task"),
            )
            .on_press(move |s: &mut State| s.make_step_task(&task_folder, frame_index))
        }))
        .children(features.memory.then(|| {
            action(
                &super::icons::MEMORY,
                "Remember",
                format!("annotation-step-{step}-remember"),
            )
            .on_press(move |s: &mut State| s.remember_step(&memory_folder, frame_index))
        }))
        .child(
            action(
                &super::icons::COPY,
                "Copy picture",
                format!("annotation-step-{step}-copy"),
            )
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                s.copy_step_picture(&copy_folder, frame_index, tx)
            }),
        )
}

fn step_details(
    s: &State,
    c: &Capture,
    index: usize,
    frame: &Keyframe,
    p: Palette,
    filmstrip: bool,
) -> El {
    let step = index + 1;
    let timestamp = time(frame.t);
    let transcript_part = c
        .data
        .transcript
        .words
        .iter()
        .position(|word| word.t1 >= frame.t)
        .unwrap_or_else(|| c.data.transcript.words.len().saturating_sub(1))
        / TRANSCRIPT_CHUNK;
    let source_place = capture_place(c, if filmstrip { "filmstrip" } else { "blocks" });
    let opener_key = format!("annotation-step-time-{step}");
    let transcript_target = format!("annotation-transcript-part-{transcript_part}");
    let mut details = col().grow(1.0).min_w(0.0).gap(6.0);
    let mut actions = Some(step_actions(s, c, index, frame, p));
    for (i, mark) in c.data.marks.iter().enumerate() {
        if c.frame_for_mark(mark)
            .is_some_and(|f| f.index == frame.index)
            && let Some((heading, excerpt)) = step_excerpt(c, mark).or_else(|| {
                let heading = mark.description.as_deref()?.trim();
                (filmstrip && !heading.is_empty()).then(|| (heading, String::new()))
            })
        {
            details = details.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .key(format!("annotation-callout-{}", i + 1))
                    .child(
                        row()
                            .items_start()
                            .gap(8.0)
                            .child(mark_badge(i + 1, MARK_BADGE_LARGE))
                            .child(
                                roles::TITLE
                                    .bold()
                                    .wrap(heading, p.ink)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .role("heading"),
                            ),
                    )
                    .children((!excerpt.is_empty()).then(|| {
                        roles::READ
                            .wrap(excerpt, p.body)
                            .max_w(500.0)
                            .selectable(true)
                    }))
                    .children(
                        actions
                            .take()
                            .map(|actions| row().w_full().justify_end().child(actions)),
                    ),
            );
        }
    }
    if let Some(actions) = actions {
        details = details.child(row().w_full().justify_end().child(actions));
    }
    details.child(
        pressable(
            roles::TIME
                .line(&timestamp, p.soft)
                .decorations(vec![Span::new(0, timestamp.len()).underline(p.soft)]),
        )
        .key(format!("annotation-step-time-{step}"))
        .role("link")
        .label(format!("Transcript at {timestamp}"))
        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
            remember_opener(s, source_place.clone(), &opener_key);
            s.annotations.transcript = true;
            queue_place_jump(s, transcript_target.clone());
        }),
    )
}

impl Annotations {
    pub(super) fn on_list(&self) -> bool {
        self.notebooks.shared.is_none()
            && self.notebooks.picker.is_none()
            && self.notebooks.selected.is_none()
            && !self
                .selected
                .as_ref()
                .is_some_and(|folder| self.captures.iter().any(|c| &c.folder == folder))
    }
}

pub fn pane(s: &State, k: &Kit, p: Palette, _narrow: bool, layer: &mut Vec<El>) -> El {
    let width = (s.app_w.get() - nav::width(s) - 2.0 * SIDE_GUTTER).clamp(1.0, COLUMN);
    let mut menus = Vec::new();
    let mut content = if s.annotations.notebooks.shared.is_some() {
        notebooks::confirmation(s, p)
    } else if s.annotations.notebooks.picker.is_some() {
        notebooks::picker(s, p)
    } else if s.annotations.notebooks.selected.is_some() {
        notebooks::page(s, width, p)
    } else if let Some(c) = s
        .annotations
        .captures
        .iter()
        .find(|c| Some(&c.folder) == s.annotations.selected.as_ref())
    {
        capture_page(s, c, width, p, &mut menus)
    } else {
        let refresh = crate::ui::widgets::action(
            if s.annotations.loading {
                "Refreshing..."
            } else {
                "Refresh"
            },
            p,
        )
        .key("annotations-refresh")
        .on_press(|s: &mut State| s.refresh_annotations());
        let meta = col()
            .gap(4.0)
            .child(roles::SMALL.wrap("Screen captures and the words around each mark.", p.soft))
            .child(roles::META.wrap("Local on this PC", p.faint));
        let mut list = col()
            .w_full()
            .child(screen_header(
                text("Annotations"),
                Some(meta),
                vec![refresh],
                p,
            ))
            .child(notebooks::list_section(s, p));
        let read_failed = s
            .annotations
            .errors
            .iter()
            .any(|error| error != CAPTURES_FOLDER_MISSING);
        if s.annotations.captures.is_empty() && (s.annotations.loading || !read_failed) {
            let state = if s.annotations.loading {
                loading_state("Looking for captures...", s, p).role("status")
            } else {
                let title = if s.annotations.disabled {
                    "Hex Annotate is turned off"
                } else {
                    "No annotations yet"
                };
                let hint = if let Some(shortcut) = &s.annotations.shortcut {
                    format!("In Hex, turn on Annotate and press {shortcut} to draw and talk.")
                } else {
                    "In Hex, turn on Annotate, then record your screen while you draw and talk."
                        .into()
                };
                empty_state(title, &hint, None, p)
            };
            list = list.child(state);
        } else {
            let mut rows = col().w_full();
            for c in &s.annotations.captures {
                let capture_key = media::capture_key(c);
                let row_key = format!("{ROW_KEY}{capture_key}");
                let opener_key = row_key.clone();
                rows = rows.child(
                    pressable(
                        row()
                            .w_full()
                            .gap(12.0)
                            .px(16.0)
                            .py(row_height(24.0) / 2.0)
                            .items_center()
                            .child(thumbnail(
                                s,
                                &c.folder,
                                format!("annotation-thumbnail-{capture_key}"),
                                p,
                            ))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(4.0)
                                    .child(roles::META.wrap(c.app(), p.soft))
                                    .child(roles::TITLE.wrap(c.title(), p.ink).max_lines(2))
                                    .child(facts(c, p)),
                            ),
                    )
                    .key(row_key)
                    .label(format!("{}: {}", c.app(), c.title()))
                    .radius(corner(9.0))
                    .hover(p.chip)
                    .on_press(move |s: &mut State| {
                        remember_opener(s, LIST_PLACE.into(), &opener_key);
                        s.select_annotation_key(&capture_key);
                    }),
                );
            }
            list = list.child(hex::settings::card("Captures, newest first", rows, p));
        }
        list
    };
    let place = if s.annotations.notebooks.shared.is_some() {
        if let Some(id) = s.annotations.notebooks.selected.as_ref() {
            notebook_place(id, "share")
        } else if let Some(c) = s
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == s.annotations.selected.as_ref())
        {
            capture_place(c, "share")
        } else {
            "share".into()
        }
    } else if let Some(c) = s.annotations.notebooks.picker.as_ref() {
        capture_place(c, "picker")
    } else if let Some(id) = s.annotations.notebooks.selected.as_ref() {
        notebook_place(
            id,
            if s.annotations.notebooks.note_open {
                "note"
            } else if s.annotations.notebooks.meta {
                "details"
            } else {
                "captures"
            },
        )
    } else if let Some(c) = s
        .annotations
        .captures
        .iter()
        .find(|c| Some(&c.folder) == s.annotations.selected.as_ref())
    {
        capture_place(c, capture_view(s))
    } else {
        LIST_PLACE.into()
    };
    if let Some(mount) = copy_ready_mount(s) {
        content = content.child(mount);
    }
    for error in &s.annotations.errors {
        content = content.child(error_state("Annotation problem", error, None, p));
    }
    if !s.annotations.note_open && s.annotations.review.is_none() {
        content = content.children(status_line(s, p));
    }
    content = content.child(place_marker(place.clone()));
    if !frames_loading(s) {
        content = content.child(place_restore_marker(place.clone()));
    }
    content = content.children(pending_jump_marker(s));
    let viewport = track_place_scroll(
        s,
        super::widgets::scroll(
            page_shell(content.pt(20.0).pb(super::ask::FADE_CLEAR), None, p),
            "annotations-pane",
        ),
        place,
    );
    let page = col()
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(viewport)
        .child(super::ask::overlay(s, k, p, layer));
    rune_kit::root(page, menus)
        .key("annotation-menu-root")
        .grow(1.0)
        .min_h(0.0)
}

pub fn scene(s: &mut State, name: &str) {
    hex::scene(s, false);
    s.go_home();
    s.annotations.open = true;
    s.annotations.loading = false;
    s.annotations.errors.clear();
    s.annotations.can_record = true;
    s.ai_notes.settings = Some(sidenote::core::notes::NotesSettings {
        helper: Some(sidenote::core::notes::Helper::Claude),
        model: "claude-sonnet-5-5".into(),
        ..Default::default()
    });
    s.annotations.captures = if name == "annotations-empty" {
        Vec::new()
    } else {
        annotations::scan(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/annotations"),
        )
        .captures
    };
    super::scene_sidebar(s, true);
    if (name.starts_with("annotation-capture")
        || name == "annotation-transcript"
        || matches!(
            name,
            "annotation-review" | "annotation-drafting" | "annotation-note"
        ))
        && let Some(c) = s.annotations.captures.first().cloned()
    {
        s.annotations.selected = Some(c.folder.clone());
        s.annotations.images = images(&c, Arc::new(|| {}), true);
        s.annotations.source_fingerprint = media::source_fingerprint(&c).ok();
        s.annotations.transcript = name == "annotation-transcript";
        if name == "annotation-review" {
            s.review_annotation();
            if let Some(frames) = &mut s.annotations.review {
                frames[0].masks.push(media::SYNTHETIC_MASK);
            }
        }
        if name == "annotation-review" {
            s.prepare_annotation_preview();
        }
        if matches!(name, "annotation-drafting" | "annotation-note") {
            let review: Vec<_> = c
                .data
                .keyframes
                .iter()
                .enumerate()
                .map(|(i, f)| ReviewFrame {
                    index: f.index,
                    included: true,
                    masks: if i == 0 {
                        vec![media::SYNTHETIC_MASK]
                    } else {
                        Vec::new()
                    },
                })
                .collect();
            let approved =
                media::approve(&c, &review, &s.store.root).expect("synthetic annotation approval");
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tools/ui-fixtures/annotation-note.json");
            let value = std::fs::read(fixture)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .filter(|n| note::validate(n, &approved).is_ok())
                .unwrap_or_else(|| note::synthetic_note(&approved));
            s.annotations.approved = Some(approved);
            s.annotations.note_open = true;
            s.load_annotation_note_images();
            if name == "annotation-note" {
                s.annotations.note = Some(value);
                s.annotations.status = "Annotation note saved on this PC.".into();
            } else {
                s.annotations.busy = true;
                s.annotations.ticket = Some(s.annotations.epoch.begin());
                s.annotations.status = "Writing the annotation note...".into();
                let summary = value["summary"].as_str().unwrap_or("");
                let preview: String = summary.chars().take(135).collect();
                s.annotations.stream = format!(
                    "{{\"title\":{},\"summary\":{}",
                    value["title"],
                    serde_json::to_string(&preview)
                        .unwrap()
                        .trim_end_matches('"')
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_list_uses_shared_layout_and_states() {
        use rune::{Env, Runtime, text::TextSystem};

        for (width, column_width) in [(1320.0, 640.0), (360.0, 328.0)] {
            let root = tempfile::tempdir().unwrap();
            let store = sidenote::core::StateStore::new(root.path().to_path_buf());
            let mut s = State::new_in(Some(store), false);
            s.go_home();
            s.annotations.open = true;
            s.sidebar_open.set(true);
            let mut rt = Runtime::with_text(
                s,
                super::super::view,
                (width, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let shell = rt.presented("page-shell").unwrap().0;
            let header = rt.presented("screen-header").unwrap().0;
            assert_eq!(header[0], shell[0] + (shell[2] - column_width) / 2.0);
            assert_eq!(header[2], column_width);
            let empty = rt
                .elements()
                .into_iter()
                .find(|el| el.text.as_deref() == Some("No annotations yet"))
                .unwrap();
            assert_eq!(empty.rect[0], header[0]);
            assert!(rt.find("annotations-refresh").is_some());
            rt.update(|s, _| s.annotations.loading = true);
            rt.set_system_reduced_motion(false);
            rt.frame(0.0);
            assert!(rt.find("loading-spinner").is_some());
            rt.set_system_reduced_motion(true);
            rt.frame(0.0);
            assert!(rt.find("loading-spinner").is_none());
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| { el.text.as_deref() == Some("Looking for captures...") })
            );
            let obsolete_empty = |el: &rune::ElementInfo| {
                !el.exiting && el.text.as_deref() == Some("No annotations yet")
            };
            assert!(!rt.elements().iter().any(obsolete_empty));
        }
    }

    #[test]
    fn capture_steps_fit_the_column_and_back_opens_notes() {
        use rune::{Env, Runtime, text::TextSystem};

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.annotations.filmstrip = true;
        s.annotations.open = true;
        s.annotations.captures[0]
            .data
            .keyframes
            .resize(6, Keyframe::default());
        s.annotations.transcript = true;
        let mut rt = Runtime::with_text(
            s,
            super::super::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);
        let click = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
            for _ in 0..200 {
                if !rt.elements().iter().any(|e| e.exiting) {
                    break;
                }
                rt.frame(0.05);
            }
            rt.settle_all();
            rt.frame(0.0);
        };
        assert!(rt.presented("annotation-transcript").is_some());
        assert!(rt.presented("annotation-view").is_none());
        click(&mut rt, "annotation-steps");
        assert!(!rt.state.annotations.transcript);
        assert!(rt.presented("annotation-transcript").is_none());
        assert!(rt.presented("annotation-view").is_some());
        for key in ["annotation-filmstrip", "annotation-filmstrip-view"] {
            assert_eq!(rt.presented(key).unwrap().0[2], COLUMN);
        }
        for (key, expected) in [(Key::Right, 1), (Key::Left, 0)] {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
            assert_eq!(rt.state.annotations.filmstrip_step, expected);
        }
        assert!(rt.elements().iter().any(|el| {
            el.key.as_deref() == Some("annotations-back")
                && el.help.as_deref() == Some("Back to Notes")
        }));
        click(&mut rt, "annotations-back");
        assert!(rt.state.page() == nav::Page::Meetings);
        assert!(rt.state.annotations.selected.is_none());
    }

    #[test]
    fn steps_sizes_arrows_and_text_focus_guard() {
        use rune::{Env, Runtime, text::TextSystem};

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        let capture = s.annotations.captures[0].clone();
        s.annotations.selected = Some(capture.folder.clone());
        s.annotations.images = images(&capture, Arc::new(|| {}), true);
        s.annotations.open = true;
        s.annotations.filmstrip = true;
        if s.annotations.captures[0].data.keyframes.len() < 2 {
            s.annotations.captures[0]
                .data
                .keyframes
                .resize(2, Keyframe::default());
        }
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        let mut rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);

        let press = |rt: &mut Runtime<State>, key: Key| {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
        };

        let thumb = rt.presented("annotation-thumbnail-1").unwrap().0;
        assert_eq!(thumb[2], 148.0);
        let main_img = rt
            .presented(&format!(
                "annotation-image-{}",
                rt.state.annotations.captures[0].data.keyframes[0].index
            ))
            .unwrap()
            .0;
        assert_eq!(main_img[2], 640.0);

        press(&mut rt, Key::Right);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        press(&mut rt, Key::Left);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);

        rt.update(|s, _| s.annotations.filmstrip = false);
        rt.frame(0.0);
        let block_img = rt
            .presented(&format!(
                "annotation-image-{}",
                rt.state.annotations.captures[0].data.keyframes[0].index
            ))
            .unwrap()
            .0;
        assert_eq!(block_img[2], 260.0);
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);

        rt.update(|s, _| s.search.focused = true);
        press(&mut rt, Key::Right);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);
        rt.update(|s, _| {
            s.search.focused = false;
            s.annotations.model.focused = true;
        });
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);
        rt.update(|s, _| s.annotations.model.focused = false);
        press(&mut rt, Key::Right);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        let mark_colors = |dark: bool| {
            let mut s = State::new_in(
                Some(sidenote::core::StateStore::new(root.path().to_path_buf())),
                false,
            );
            s.annotations.captures = vec![capture.clone()];
            s.annotations.selected = Some(capture.folder.clone());
            s.annotations.images = images(&capture, Arc::new(|| {}), true);
            s.annotations.open = true;
            s.annotations.filmstrip = true;
            s.app_w.set(pane_width + nav::width(&s));
            let view: fn(&State, &mut rune::Cx<State>) -> El = if dark {
                |s, _| {
                    let p = theme::palette(true);
                    pane(s, &theme::kit(&p), p, false, &mut Vec::new())
                }
            } else {
                |s, _| {
                    let p = theme::palette(false);
                    pane(s, &theme::kit(&p), p, false, &mut Vec::new())
                }
            };
            let mut themed = Runtime::with_text(
                s,
                view,
                (pane_width, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            themed.settle_all();
            themed.frame(0.0);
            let els = themed.elements();
            let by_key = |k: &str| els.iter().find(|e| e.key.as_deref() == Some(k)).unwrap();
            let outer = by_key("annotation-box-1");
            let inner = by_key("annotation-box-inner-1");
            let badge = by_key("annotation-badge-1");
            let label = els
                .iter()
                .find(|e| {
                    e.text.as_deref() == Some("1")
                        && e.rect[0] >= badge.rect[0]
                        && e.rect[1] >= badge.rect[1]
                        && e.rect[0] + e.rect[2] <= badge.rect[0] + badge.rect[2] + 1.0
                        && e.rect[1] + e.rect[3] <= badge.rect[1] + badge.rect[3] + 1.0
                })
                .unwrap();
            (
                outer.border_color,
                inner.border_color,
                badge.fill,
                badge.border_color,
                label.text_color,
            )
        };
        assert_eq!(mark_colors(false), mark_colors(true));
    }

    #[test]
    fn thumbnail_marks_follow_fitted_image_rect_and_skip_missing() {
        use image::{ImageFormat, Rgba, RgbaImage};
        use rune::{Env, Runtime, text::TextSystem};
        use std::io::Cursor;

        let png = |w: u32, h: u32| {
            let mut bytes = Vec::new();
            RgbaImage::from_pixel(w, h, Rgba([120, 120, 120, 255]))
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .unwrap();
            bytes
        };
        let load = |w: u32, h: u32| {
            let img = ImageCache::new(Arc::new(|| {})).load(png(w, h));
            img.wait().unwrap();
            Ok(img)
        };
        let make_capture = |box_norm: [f32; 4]| Capture {
            folder: PathBuf::from("fit.scrawl"),
            data: serde_json::from_value(serde_json::json!({
                "id": "fit",
                "keyframes": [
                    {"index": 1, "t": 1.0, "file": "frames/1.png"},
                    {"index": 2, "t": 2.0, "file": "frames/2.png"},
                    {"index": 3, "t": 3.0, "file": "frames/3.png"}
                ],
                "marks": [
                    {"t0": 1.0, "t1": 1.0, "frame": 1, "boxNorm": box_norm},
                    {"t0": 2.0, "t1": 2.0, "frame": 2, "boxNorm": box_norm},
                    {"t0": 3.0, "t1": 3.0, "frame": 3, "boxNorm": box_norm}
                ]
            }))
            .unwrap(),
        };
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let capture = make_capture([0.25, 0.5, 0.5, 0.25]);
        s.annotations.selected = Some(capture.folder.clone());
        s.annotations.captures = vec![capture];
        s.annotations.images = vec![load(160, 90), load(90, 160), Err("missing".into())];
        s.annotations.open = true;
        s.annotations.filmstrip = true;
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        let mut rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);

        let approx = |a: f32, b: f32| assert!((a - b).abs() < 0.05, "{a} != {b}");
        let t1 = rt.presented("annotation-thumbnail-1").unwrap().0;
        let m1 = rt.presented("annotation-thumb-1-box-1").unwrap().0;
        approx(m1[0] - t1[0], 0.25 * 148.0);
        approx(m1[1] - t1[1], 4.375 + 0.5 * 83.25);
        approx(m1[2], 0.5 * 148.0);
        approx(m1[3], 0.25 * 83.25);

        let t2 = rt.presented("annotation-thumbnail-2").unwrap().0;
        let m2 = rt.presented("annotation-thumb-2-box-2").unwrap().0;
        approx(m2[0] - t2[0], 48.125 + 0.25 * 51.75);
        approx(m2[1] - t2[1], 0.5 * 92.0);
        approx(m2[2], 0.5 * 51.75);
        approx(m2[3], 0.25 * 92.0);

        assert!(rt.presented("annotation-thumbnail-3").is_some());
        assert!(rt.presented("annotation-thumb-3-box-3").is_none());
    }

    #[test]
    fn up_down_return_false_at_bounds_and_on_single_step_note() {
        use rune::{Env, Runtime, text::TextSystem};
        use std::cell::Cell;

        thread_local! {
            static LAST_HANDLED: Cell<bool> = const { Cell::new(false) };
        }
        let make_rt = |steps: usize| {
            let root = tempfile::tempdir().unwrap();
            let store = sidenote::core::StateStore::new(root.path().to_path_buf());
            let mut s = State::new_in(Some(store), false);
            let keyframes: Vec<_> = (1..=steps)
                .map(|i| serde_json::json!({"index": i, "t": i as f64}))
                .collect();
            let capture = Capture {
                folder: PathBuf::from("keys.scrawl"),
                data: serde_json::from_value(serde_json::json!({
                    "id": "keys",
                    "keyframes": keyframes
                }))
                .unwrap(),
            };
            s.annotations.selected = Some(capture.folder.clone());
            s.annotations.captures = vec![capture];
            s.annotations.open = true;
            s.annotations.filmstrip = false;
            let mut rt = Runtime::with_text(
                s,
                |s, _| {
                    let p = theme::palette(false);
                    pane(s, &theme::kit(&p), p, false, &mut Vec::new())
                },
                (COLUMN + 2.0 * SIDE_GUTTER, 900.0),
                Env::default(),
                TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.on_key = Some(|s, e, tx| {
                let res = super::super::on_key(s, e, tx);
                LAST_HANDLED.with(|cell| cell.set(res));
                res
            });
            rt.settle_all();
            rt.frame(0.0);
            rt
        };
        let press = |rt: &mut Runtime<State>, key: Key| {
            LAST_HANDLED.with(|cell| cell.set(false));
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
            LAST_HANDLED.with(Cell::get)
        };

        let mut rt = make_rt(1);
        assert!(!press(&mut rt, Key::Up));
        assert!(!press(&mut rt, Key::Down));
        assert!(press(&mut rt, Key::Left));
        assert!(press(&mut rt, Key::Right));

        let mut rt = make_rt(2);
        assert!(!press(&mut rt, Key::Up));
        assert!(press(&mut rt, Key::Down));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        assert!(!press(&mut rt, Key::Down));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        assert!(press(&mut rt, Key::Up));
        assert_eq!(rt.state.annotations.filmstrip_step, 0);
        assert!(press(&mut rt, Key::Left));
        assert!(press(&mut rt, Key::Right));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
    }

    #[test]
    fn annotation_details_use_shared_layout_and_loading_status() {
        use rune::{Env, Runtime, rune_a11y::Role, text::TextSystem};
        use sidenote::core::annotations::notebook::Notebook;

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.annotations.filmstrip = true;
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        let mut rt = Runtime::with_text(
            s,
            |s, cx| {
                s.ask_settings.reduced_motion.set(cx.is_reduced_motion());
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 600.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        for reduced_motion in [false, true] {
            rt.set_system_reduced_motion(reduced_motion);
            rt.frame(0.0);
            let tree = rt.accessibility_tree();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.role() == Role::Status)
            );
        }
        let switch = rt.presented("annotation-view").unwrap().0;
        let filmstrip = rt.presented("annotation-filmstrip-view").unwrap().0;
        assert_eq!(filmstrip[1] - (switch[1] + switch[3]), 16.0);

        rt.update(|s, _| {
            s.annotations.filmstrip = false;
            s.annotations.images.clear();
        });
        rt.frame(0.0);
        let polite_loading = |rt: &Runtime<State>| {
            let tree = rt.accessibility_tree();
            tree.nodes
                .iter()
                .filter(|(_, node)| {
                    node.role() == Role::Status
                        && node.live() == Some(rune::rune_a11y::Live::Polite)
                        && node.label().is_some_and(|label| !label.is_empty())
                })
                .count()
        };
        let muted_loading = |rt: &Runtime<State>| {
            let tree = rt.accessibility_tree();
            tree.nodes
                .iter()
                .filter(|(_, node)| {
                    node.role() == Role::Button && node.live() == Some(rune::rune_a11y::Live::Off)
                })
                .count()
        };
        assert_eq!(polite_loading(&rt), 1);
        assert_eq!(muted_loading(&rt), 2);
        assert!(rt.presented("annotation-frames-loading").is_some());

        let loaded_frame = || {
            let image = ImageCache::new(Arc::new(|| {})).rgba(1, 1, vec![0, 0, 0, 255]);
            image.wait().unwrap();
            Ok(image)
        };
        rt.update(|s, _| {
            s.annotations.images = vec![loaded_frame()];
        });
        rt.frame(0.0);
        assert_eq!(polite_loading(&rt), 1);
        assert!(rt.presented("annotation-frames-loading").is_some());

        rt.update(|s, _| {
            s.annotations.images = vec![loaded_frame(), loaded_frame()];
        });
        rt.frame(0.0);
        assert_eq!(polite_loading(&rt), 0);
        assert!(rt.presented("annotation-frames-loading").is_none());

        rt.update(|s, _| {
            let book = Notebook::new("Sample notebook");
            s.annotations.notebooks.selected = Some(book.id.clone());
            s.annotations.notebooks.books.push(book);
        });
        rt.frame(0.0);
        let action = rt.presented("write-notebook-note").unwrap().0;
        let elements = rt.elements();
        let (_, instructions) = elements
            .iter()
            .filter_map(|el| Some((el.text.as_deref()?, el.rect)))
            .find(|(text, _)| text.starts_with("Uses each capture's note"))
            .unwrap();
        assert_eq!(instructions[1] - (action[1] + action[3]), 14.0);
    }

    fn alternate_page_runtime(s: State) -> rune::Runtime<State> {
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt
    }

    fn visible_text_rect(rt: &rune::Runtime<State>, matches: impl Fn(&str) -> bool) -> [f32; 4] {
        rt.elements()
            .iter()
            .find(|el| !el.exiting && el.text.as_deref().is_some_and(&matches))
            .unwrap()
            .rect
    }

    #[test]
    fn capture_review_has_one_shared_header_gap() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/annotations/synthetic.scrawl");
        let capture = annotations::read_capture(&fixture).unwrap();
        s.annotations.selected = Some(capture.folder.clone());
        s.annotations.source_fingerprint = Some(media::source_fingerprint(&capture).unwrap());
        s.annotations.captures.push(capture);
        s.review_annotation();
        assert!(
            s.annotations.review.is_some(),
            "Write note should open capture review"
        );
        let rt = alternate_page_runtime(s);
        let facts = visible_text_rect(&rt, |text| text.ends_with("\u{a0}marks"));
        let section = visible_text_rect(&rt, |text| text == "Review before sending");
        assert_eq!(section[1] - (facts[1] + facts[3]), 14.0);
    }

    #[test]
    fn notebook_metadata_has_one_shared_header_gap() {
        use sidenote::core::annotations::notebook::Notebook;

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let book = Notebook::new("Sample notebook");
        s.annotations.notebooks.selected = Some(book.id.clone());
        s.annotations.notebooks.title = TextEdit::new(&book.title);
        s.annotations.notebooks.books.push(book);
        s.annotations.notebooks.meta = true;
        let rt = alternate_page_runtime(s);
        let heading = visible_text_rect(&rt, |text| text == "Notebook details");
        let input = rt.presented("notebook-title").unwrap().0;
        assert_eq!(input[1] - (heading[1] + heading[3]), 14.0);
    }

    #[test]
    fn notebook_note_has_one_shared_header_gap() {
        use sidenote::core::annotations::notebook;

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let (mut book, inputs, _) = notebook::synthetic(root.path(), 1).unwrap();
        book.note = Some(notebook::synthetic_document(&book, &inputs).unwrap());
        book.note_revision = book.revision;
        s.annotations.notebooks.selected = Some(book.id.clone());
        s.annotations.notebooks.books.push(book);
        s.annotations.notebooks.note_open = true;
        let rt = alternate_page_runtime(s);
        let heading = rt.presented("notebook-note-title").unwrap().0;
        let summary = rt.presented("notebook-note-summary").unwrap().0;
        assert_eq!(summary[1] - (heading[1] + heading[3]), 14.0);
    }

    #[test]
    fn scanned_capture_roots_are_normalized_and_kept_on_state() {
        let temp = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(temp.path().join("state"));
        let mut s = State::new_in(Some(store), false);
        let reported = temp.path().join("engine-reported");
        let fallback = temp.path().join("fallback");
        let mut expected = s.annotations.capture_roots.clone();
        expected.push(reported.clone());
        for roots in [
            Some(vec![reported.clone(), reported.clone()]),
            Some(vec![reported.clone()]),
            None,
        ] {
            s.apply_event(Event::Annotations(Msg::Scanned {
                scan: Scan::default(),
                roots,
                shortcut: None,
                disabled: false,
                can_record: true,
            }));
        }
        assert_eq!(s.annotations.capture_roots, expected);
        s.apply_event(Event::Annotations(Msg::Scanned {
            scan: Scan::default(),
            roots: Some(vec![fallback.clone()]),
            shortcut: None,
            disabled: false,
            can_record: true,
        }));
        expected.push(fallback.clone());
        assert_eq!(s.annotations.capture_roots, expected);
        s.apply_event(Event::Annotations(Msg::CaptureRoots(vec![fallback])));
        assert_eq!(s.annotations.capture_roots, expected);
    }

    #[test]
    fn an_older_scan_keeps_the_open_capture_page() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/annotations/synthetic.scrawl");
        let open = annotations::read_capture(&fixture).unwrap();
        let mut other = open.clone();
        other.folder = root.path().join("other.scrawl");
        s.annotations.open = true;
        s.annotations.selected = Some(open.folder.clone());
        s.annotations.captures = vec![other, open.clone()];
        for _ in 0..2 {
            s.apply_event(Event::Annotations(Msg::Scanned {
                scan: Scan::default(),
                roots: None,
                shortcut: None,
                disabled: false,
                can_record: true,
            }));
            let folders: Vec<_> = s.annotations.captures.iter().map(|c| &c.folder).collect();
            assert_eq!(folders, [&open.folder]);
            assert_eq!(s.annotations.selected.as_ref(), Some(&open.folder));
        }
    }

    #[test]
    fn vanished_source_cancels_job_and_explains_why() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("sample.hexannotation");
        std::fs::create_dir_all(folder.join("frames")).unwrap();
        std::fs::write(
            folder.join("annotation.json"),
            r#"{"formatVersion":1,"annotation":{"id":"sample","keyframes":[
                {"index":1,"file":"frames/frame-01.png","reason":"Materials marked"}
            ]}}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("frames/frame-01.png"),
            include_bytes!("../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
        )
        .unwrap();

        let store = sidenote::core::StateStore::new(root.path().join("state"));
        let mut s = State::new_in(Some(store), false);
        s.annotations.open = true;
        s.annotations.captures = annotations::scan(root.path()).captures;
        let capture = &s.annotations.captures[0];
        assert_eq!(capture.folder, folder);
        let approved = media::approve(
            capture,
            &[ReviewFrame {
                index: 1,
                included: true,
                masks: Vec::new(),
            }],
            &s.store.root,
        )
        .unwrap();
        let saved = note::synthetic_note(&approved);
        let note_folder = approved.folder.clone();
        note::save(&note_folder, &saved).unwrap();
        media::publish_latest(&s.store.root, &approved).unwrap();
        let link_folder = media::note_folder(&s.store.root, capture);
        let saved_link = load_latest_note_link(&link_folder).unwrap().unwrap();
        s.annotations.approved = Some(approved);
        s.annotations.selected = Some(folder.clone());
        s.annotations.note_open = true;
        s.annotations.note = Some(saved.clone());
        s.annotations.review = Some(Vec::new());
        let ticket = s.begin_annotation_note();
        assert!(s.annotations.working());
        assert!(ticket.current());

        let deliver = |s: &mut State, scan| {
            s.apply_event(Event::Annotations(Msg::Scanned {
                scan,
                roots: Some(vec![root.path().to_path_buf()]),
                shortcut: None,
                disabled: false,
                can_record: true,
            }));
        };
        let assert_retained = |s: &State| {
            assert_eq!(s.annotations.selected.as_ref(), Some(&folder));
            assert!(s.annotations.review.is_some());
            assert!(s.annotation_job_current(ticket.id));
            assert!(s.annotations.working());
        };
        let duplicate = root.path().join("duplicate.scrawl");
        std::fs::create_dir(&duplicate).unwrap();
        std::fs::write(duplicate.join("scrawl.json"), r#"{"id":"sample"}"#).unwrap();
        let scan = annotations::scan(root.path());
        assert!(scan.errors.is_empty());
        assert_eq!(scan.captures[0].folder, duplicate);
        deliver(&mut s, scan);
        assert_retained(&s);

        std::fs::rename(&folder, root.path().join("trashed")).unwrap();
        let mut scan = annotations::scan(root.path());
        scan.errors.push("Synthetic scan error".into());
        deliver(&mut s, scan);
        assert_retained(&s);

        deliver(&mut s, annotations::scan(root.path()));
        assert!(ticket.cancel.stopped());
        assert!(!ticket.current());
        assert!(s.annotations.ticket.is_none());
        assert!(!s.annotations.working());
        assert!(s.annotations.selected.is_none());
        assert!(!s.annotations.note_open);
        assert!(s.annotations.review.is_none());
        assert_eq!(
            s.annotations.status,
            "Source unavailable. Sidenote could not find this capture in Hex."
        );

        let replacement = s.begin_annotation_note();
        let status = s.annotations.status.clone();
        let assert_replacement = |s: &State| {
            assert!(s.annotation_job_current(replacement.id));
            assert!(s.annotations.working());
            assert_eq!(s.annotations.status, status);
            assert_eq!(s.annotations.note.as_ref(), Some(&saved));
        };
        s.apply_event(Event::Annotations(Msg::Progress {
            id: ticket.id,
            progress: Progress::Final {
                note: serde_json::json!({"title": "Late note"}),
                seconds: 0.0,
            },
        }));
        assert_replacement(&s);
        s.apply_event(Event::Annotations(Msg::Finished {
            id: ticket.id,
            result: Err("Late worker error".into()),
        }));
        assert_replacement(&s);
        assert_eq!(note::load(&note_folder).unwrap(), Some(saved));
        assert_eq!(
            load_latest_note_link(&link_folder).unwrap(),
            Some(saved_link)
        );
    }

    #[cfg(windows)]
    #[test]
    fn annotation_worker_exit_restores_install_and_retry() {
        use crate::ui::updates::{self, install_tests};

        let mut s = install_tests::ready_card().state;
        (s.events_tx, s.events_rx) = std::sync::mpsc::channel();
        s.annotations.last_review = Some(Vec::new());
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let p = theme::palette(false);
                col()
                    .child(updates::section(s, p))
                    .child(note_page(s, 690.0, p, col()))
            },
            (690.0, 1000.0),
            rune::Env::default(),
        );
        for panics in [true, false] {
            let ticket = rt.state.begin_annotation_note();
            install_tests::assert_install(&mut rt, "Waiting for the annotation note to finish.");
            assert!(rt.find("annotation-note-retry").is_none());
            let worker = rt
                .state
                .spawn_annotation_note(ticket.id, move |_| {
                    assert!(!panics, "synthetic annotation worker panic");
                })
                .unwrap();
            assert_eq!(worker.join().is_err(), panics);
            let event = rt.state.events_rx.try_recv().unwrap();
            rt.update(|s, _| s.apply_event(event));
            assert!(rt.state.annotations.status.contains("worker stopped"));
            install_tests::assert_install(&mut rt, updates::READY);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| { e.key.as_deref() == Some("annotation-note-retry") && e.focusable })
            );
        }
    }

    #[test]
    fn step_text_needs_a_heading_and_words_and_keeps_at_most_two_sentences() {
        let mut capture = Capture {
            folder: PathBuf::new(),
            data: serde_json::from_value(serde_json::json!({
                "transcript": {"words": [
                    {"t0": 0.0, "t1": 0.5, "text": "First."},
                    {"t0": 0.5, "t1": 1.0, "text": "Second!"},
                    {"t0": 1.0, "t1": 1.5, "text": "Third?"}
                ]}
            }))
            .unwrap(),
        };
        let mut mark = Mark {
            description: Some("  Sample mark  ".into()),
            t1: 1.0,
            ..Default::default()
        };
        assert_eq!(
            step_excerpt(&capture, &mark),
            Some(("Sample mark", "First. Second!".into()))
        );
        mark.description = Some("  ".into());
        assert_eq!(step_excerpt(&capture, &mark), None);
        mark.description = Some("Sample mark".into());
        capture.data.transcript.words.clear();
        assert_eq!(step_excerpt(&capture, &mark), None);
    }

    #[test]
    fn step_excerpt_recovers_the_start_of_a_clipped_sentence() {
        let capture = Capture {
            folder: PathBuf::new(),
            data: serde_json::from_value(serde_json::json!({
                "transcript": {"words": [
                    {"t0": 0.0, "t1": 1.0, "text": "Earlier."},
                    {"t0": 5.0, "t1": 6.0, "text": "Bring"},
                    {"t0": 7.0, "t1": 8.0, "text": "cards.”"},
                    {"t0": 9.0, "t1": 10.0, "text": "Thanks!"}
                ]}
            }))
            .unwrap(),
        };
        let mark = Mark {
            description: Some("Materials".into()),
            t0: 10.0,
            t1: 10.0,
            ..Default::default()
        };
        assert_eq!(
            step_excerpt(&capture, &mark),
            Some(("Materials", "Bring cards.” Thanks!".into()))
        );
    }

    #[test]
    fn hints_use_only_reported_non_secret_annotation_settings() {
        let settings =
            serde_json::from_value::<Vec<sidenote::hex_engine::Setting>>(serde_json::json!([
                {"key":"labs.annotate","value":false,"kind":"boolean","writable":true},
                {"key":"shortcuts.annotate","value":"Ctrl+Alt+A","kind":"string","writable":true},
                {"key":"dictation.shortcut","value":"Ctrl+D","kind":"string","writable":true}
            ]))
            .unwrap();
        assert_eq!(hex_hints(&settings), (Some("Ctrl+Alt+A".into()), true));
        assert_eq!(hex_hints(&[]), (None, false));
        let mut secret = settings[1].clone();
        secret.secret = true;
        assert_eq!(hex_hints(&[secret]), (None, false));
    }

    #[test]
    fn escape_closes_only_the_notebook_picker() {
        use rune::{Env, Runtime, text::TextSystem};

        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        let folder = s.annotations.captures[0].folder.clone();
        s.annotations.open = true;
        s.annotations.selected = Some(folder.clone());
        s.choose_notebook_for_capture();
        assert!(s.annotations.notebooks.picker.is_some());

        let mut rt = Runtime::with_text(
            s,
            super::super::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);

        let press_esc = |rt: &mut Runtime<State>| {
            rt.key(rune::KeyEvent {
                key: Key::Escape,
                mods: rune::Mods::default(),
            });
            rt.settle_all();
            rt.frame(0.0);
        };

        press_esc(&mut rt);
        assert!(rt.state.annotations.notebooks.picker.is_none());
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));
        assert!(rt.state.annotations.open);

        rt.update(|s, _| {
            s.annotations.review = Some(Vec::new());
            s.annotations.note_open = true;
        });
        press_esc(&mut rt);
        assert!(rt.state.annotations.review.is_none());
        assert!(rt.state.annotations.note_open);
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));

        press_esc(&mut rt);
        assert!(!rt.state.annotations.note_open);
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&folder));

        press_esc(&mut rt);
        assert!(rt.state.annotations.selected.is_none());
    }

    fn step_action_state(root: &std::path::Path, filmstrip: bool) -> State {
        let store = sidenote::core::StateStore::new(root.to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.config.features.annotations = true;
        s.config.features.tasks = true;
        s.config.features.memory = true;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.annotations.filmstrip = filmstrip;
        s.annotations.open = true;
        s
    }

    fn picture_reply(s: &State) -> Msg {
        loop {
            if let Event::Annotations(msg @ (Msg::PicturesReady | Msg::NotebookImages { .. })) = s
                .events_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap()
            {
                return msg;
            }
        }
    }

    #[test]
    fn review_reads_off_thread_and_keeps_new_masks_and_text() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        let (_, _, captures) = annotations::notebook::synthetic(root.path(), 1).unwrap();
        s.annotations.captures = captures;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.annotations.source_fingerprint =
            media::source_fingerprint(&s.annotations.captures[0]).ok();
        let reads = file_reads::Scope::begin();
        s.review_annotation();
        assert!(s.annotations.preview.is_none());
        assert!(s.annotations.pictures.preview.is_some());
        let reply = picture_reply(&s);
        s.annotations.review.as_mut().unwrap()[0]
            .masks
            .push(media::SYNTHETIC_MASK);
        s.annotations
            .editing
            .insert("/title".into(), TextEdit::new("Draft title"));
        s.apply_annotations(reply);
        assert!(s.annotations.preview.is_none());
        s.prepare_annotation_preview();
        let reply = picture_reply(&s);
        s.apply_annotations(reply);
        let shown = s.annotations.preview_images.len();
        assert!(shown > 0);
        s.annotations.review.as_mut().unwrap()[0].masks.pop();
        s.prepare_annotation_preview();
        assert!(s.annotations.preview.is_none());
        assert_eq!(s.annotations.preview_images.len(), shown);
        s.annotations.review.as_mut().unwrap()[0]
            .masks
            .push(media::SYNTHETIC_MASK);
        s.prepare_annotation_preview();
        let reply = picture_reply(&s);
        s.apply_annotations(reply);
        assert_eq!(reads.stats().reads, 0);
        assert_eq!(
            s.annotations.preview.as_ref().unwrap().approval.review[0].masks,
            vec![media::SYNTHETIC_MASK]
        );
        assert_eq!(s.annotations.editing["/title"].text, "Draft title");
        assert!(!s.annotations.preview_images.is_empty());
    }

    #[test]
    fn late_approved_frames_and_notes_cannot_replace_another_selection() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        let (_, inputs, captures) = annotations::notebook::synthetic(root.path(), 2).unwrap();
        s.annotations.captures = captures;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        let old = Msg::Loaded {
            selection: s.annotations.selection.clone(),
            folder: s.annotations.captures[0].folder.clone(),
            approved: inputs[0].approved.clone(),
            note: inputs[0].note.clone(),
        };
        s.annotations.approved = Some(inputs[0].approved.clone());
        let reads = file_reads::Scope::begin();
        s.load_annotation_note_images();
        assert!(s.annotations.note_images.is_empty());
        let reply = picture_reply(&s);
        s.select_annotation(1);
        s.annotations
            .editing
            .insert("/summary".into(), TextEdit::new("Keep this"));
        s.apply_annotations(reply);
        assert!(s.annotations.note_images.is_empty());
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.apply_annotations(old);
        assert!(s.annotations.note.is_none());
        assert_eq!(s.annotations.editing["/summary"].text, "Keep this");
        assert_eq!(reads.stats().reads, 0);
    }

    #[test]
    fn capture_pictures_still_arrive_after_another_note_starts() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        let (_, _, captures) = annotations::notebook::synthetic(root.path(), 1).unwrap();
        let folder = captures[0].folder.clone();
        s.annotations.captures = captures;
        s.annotations.selected = Some(folder.clone());
        let images = Msg::Images {
            selection: s.annotations.selection.clone(),
            folder,
            images: vec![Err("Unreadable".into())],
            fingerprint: Some("current".into()),
        };
        s.begin_annotation_note();
        s.apply_annotations(images);
        assert_eq!(s.annotations.images.len(), 1);
        assert_eq!(s.annotations.source_fingerprint.as_deref(), Some("current"));
    }

    #[test]
    fn missing_approved_frame_finishes_loading_without_losing_note_text() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        let (_, mut inputs, _) = annotations::notebook::synthetic(root.path(), 1).unwrap();
        let mut input = inputs.pop().unwrap();
        input.approved.folder = root.path().join("unavailable");
        s.annotations.approved = Some(input.approved);
        s.annotations.note = Some(input.note.clone());
        let reads = file_reads::Scope::begin();
        s.load_annotation_note_images();
        assert!(s.annotations.pictures.note.is_some());
        let reply = picture_reply(&s);
        s.apply_annotations(reply);
        assert_eq!(reads.stats().reads, 0);
        assert!(s.annotations.pictures.note.is_none());
        assert!(s.annotations.note_images.is_empty());
        assert_eq!(s.annotations.note, Some(input.note));
    }

    #[test]
    fn notebook_images_validate_off_thread_and_report_changed_files() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        let (mut book, inputs, _) = annotations::notebook::synthetic(root.path(), 2).unwrap();
        book.note = Some(annotations::notebook::synthetic_document(&book, &inputs).unwrap());
        let id = book.id.clone();
        s.annotations.notebooks.books.push(book);
        let reads = file_reads::Scope::begin();
        s.open_notebook(&id);
        assert!(s.annotations.pictures.book_validation.is_none());
        let reply = picture_reply(&s);
        s.apply_annotations(reply);
        assert_eq!(s.annotations.pictures.book_validation, Some(Ok(())));
        assert!(!s.annotations.notebooks.images.is_empty());
        let a = &inputs[0].approved;
        std::fs::write(a.folder.join(&a.approval.frames[0].marked), b"changed").unwrap();
        s.load_book_images();
        s.annotations
            .notebooks
            .editing
            .insert("/title".into(), TextEdit::new("Keep me"));
        let reply = picture_reply(&s);
        s.apply_annotations(reply);
        assert_eq!(reads.stats().reads, 0);
        assert_eq!(
            s.annotations.pictures.book_validation,
            Some(Err(
                "Approved images changed. Review and approve again.".into()
            ))
        );
        assert!(s.annotations.notebooks.images.is_empty());
        assert_eq!(s.annotations.notebooks.editing["/title"].text, "Keep me");
    }

    pub(super) fn click_press(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        for _ in 0..200 {
            if !rt.elements().iter().any(|e| e.exiting) {
                break;
            }
            rt.frame(0.05);
        }
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn step_make_a_task_adds_one_and_reopens_it_in_both_views() {
        for filmstrip in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let s = step_action_state(root.path(), filmstrip);
            let keyframe = s.annotations.captures[0].data.keyframes[0].index;
            let mut rt = alternate_page_runtime(s);
            click_press(&mut rt, "annotation-step-1-task");
            assert_eq!(rt.state.tasks.overrides.manual.len(), 1);
            let task = &rt.state.tasks.overrides.manual[0];
            assert_eq!(task.task, "Workshop navigation");
            let source = manual_picture_source(task).expect("picture source");
            let reference = source.annotation_ref().expect("annotation reference");
            assert_eq!(reference.capture_id, "synthetic");
            assert_eq!(reference.keyframe_index, keyframe);
            click_press(&mut rt, "annotation-step-1-task");
            assert_eq!(
                rt.state.tasks.overrides.manual.len(),
                1,
                "a second press opens the task instead of adding another"
            );
            assert_eq!(rt.state.view, super::super::tasks::View::Tasks);
        }
    }

    #[test]
    fn step_remember_queues_one_proposal_in_both_views() {
        for filmstrip in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let s = step_action_state(root.path(), filmstrip);
            let keyframe = s.annotations.captures[0].data.keyframes[0].index;
            let mut rt = alternate_page_runtime(s);
            click_press(&mut rt, "annotation-step-1-remember");
            click_press(&mut rt, "annotation-step-1-remember");
            let store = MemoryStore::new(root.path().to_path_buf());
            let proposals = store.list_pending_proposals().unwrap();
            assert_eq!(proposals.len(), 1, "the same step queues one proposal");
            assert!(
                proposals[0]
                    .proposal
                    .text
                    .starts_with("Workshop navigation"),
                "proposal text is the step text: {}",
                proposals[0].proposal.text
            );
            let reference = proposals[0].proposal.sources[0]
                .annotation_ref()
                .expect("annotation source");
            assert_eq!(reference.capture_id, "synthetic");
            assert_eq!(reference.keyframe_index, keyframe);
        }
    }

    #[test]
    fn step_copy_picture_reaches_the_clipboard_in_both_views() {
        for filmstrip in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let s = step_action_state(root.path(), filmstrip);
            let clipboard = rune::clipboard::memory();
            let mut rt = alternate_page_runtime(s);
            rt.use_clipboard(&clipboard);
            click_press(&mut rt, "annotation-step-1-copy");
            assert!(
                rt.state.annotations.copy_busy.is_some(),
                "the marked picture is prepared off the UI thread"
            );
            let event = loop {
                let event = rt.state.events_rx.recv().unwrap();
                if matches!(event, Event::Annotations(Msg::StepPicture { .. })) {
                    break event;
                }
            };
            rt.update(|s, _| s.apply_event(event));
            for _ in 0..20 {
                rt.settle_all();
                rt.frame(0.05);
                if clipboard
                    .content()
                    .is_some_and(|content| content.image().is_some())
                {
                    break;
                }
            }
            assert!(
                clipboard
                    .content()
                    .is_some_and(|content| content.image().is_some()),
                "the marked picture lands on the clipboard"
            );
        }
    }

    #[test]
    fn step_copy_picture_failure_is_one_plain_line() {
        let root = tempfile::tempdir().unwrap();
        let s = step_action_state(root.path(), true);
        let mut rt = alternate_page_runtime(s);
        rt.update(|s, _| {
            s.annotations.copy_busy = Some(7);
            s.apply_event(Event::Annotations(Msg::StepPicture {
                nonce: 7,
                folder: PathBuf::from("missing.scrawl"),
                result: Err("Could not read this frame image.".into()),
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.copy_busy.is_none());
        assert!(rt.elements().iter().any(|el| {
            el.text.as_deref() == Some("Could not read this frame image.") && el.role == "status"
        }));
    }

    #[test]
    fn a_step_picture_that_finishes_after_leaving_the_note_is_not_copied() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        let folder = s.annotations.captures[0].folder.clone();
        let picture = || {
            let image = ImageCache::new(Arc::new(|| {})).rgba(1, 1, vec![0, 0, 0, 255]);
            image.wait().unwrap();
            image
        };
        for (nonce, open, copied) in [(1, true, true), (2, false, false)] {
            s.annotations.copy_ready = None;
            s.annotations.open = open;
            s.annotations.copy_busy = Some(nonce);
            s.apply_event(Event::Annotations(Msg::StepPicture {
                nonce,
                folder: folder.clone(),
                result: Ok(picture()),
            }));
            assert_eq!(s.annotations.copy_ready.is_some(), copied);
            assert!(s.annotations.copy_busy.is_none());
        }
    }

    #[test]
    fn step_actions_follow_the_tasks_and_memory_switches() {
        for filmstrip in [true, false] {
            for (tasks, memory) in [(true, false), (false, true), (false, false)] {
                let root = tempfile::tempdir().unwrap();
                let mut s = step_action_state(root.path(), filmstrip);
                s.config.features.tasks = tasks;
                s.config.features.memory = memory;
                let rt = alternate_page_runtime(s);
                assert_eq!(rt.find("annotation-step-1-task").is_some(), tasks);
                assert_eq!(rt.find("annotation-step-1-remember").is_some(), memory);
                assert!(rt.find("annotation-step-1-copy").is_some());
            }
        }
    }

    #[test]
    fn step_actions_activate_by_keyboard_in_both_views() {
        for filmstrip in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let s = step_action_state(root.path(), filmstrip);
            let mut rt = alternate_page_runtime(s);
            for key in [
                "annotation-step-1-task",
                "annotation-step-1-remember",
                "annotation-step-1-copy",
            ] {
                rt.update(|_, tx| tx.focus(key, true));
                rt.frame(0.0);
                let focused = rt
                    .elements()
                    .iter()
                    .any(|e| e.focused && e.key.as_deref() == Some(key));
                assert!(focused, "{key} is focusable");
                rt.key(rune::KeyEvent {
                    key: Key::Enter,
                    mods: rune::Mods::default(),
                });
                rt.settle_all();
                rt.frame(0.0);
            }
            assert_eq!(rt.state.tasks.overrides.manual.len(), 1);
            let store = MemoryStore::new(root.path().to_path_buf());
            assert_eq!(store.list_pending_proposals().unwrap().len(), 1);
            assert!(rt.state.annotations.copy_busy.is_some());
        }
    }

    #[test]
    fn picture_source_opens_the_note_at_its_step_or_says_the_capture_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        let folder = s.annotations.captures[0].folder.clone();
        s.open_annotation_step(AnnotationRef {
            capture_id: "synthetic".into(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert_eq!(s.annotations.selected.as_ref(), Some(&folder));
        assert_eq!(s.annotations.filmstrip_step, 1);
        s.open_annotation_step(AnnotationRef {
            capture_id: "gone".into(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert_eq!(
            s.annotations.status,
            "This capture is no longer on this computer."
        );
        let rt = alternate_page_runtime(s);
        assert!(rt.elements().iter().any(|el| {
            el.text.as_deref() == Some("This capture is no longer on this computer.")
        }));
    }

    #[test]
    fn picture_source_scrolls_to_its_step_in_blocks() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        s.annotations.selected = None;
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 360.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.update(|s, _| {
            s.open_annotation_step(AnnotationRef {
                capture_id: "synthetic".into(),
                keyframe_index: 2,
                mark_number: 0,
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.pending_jump.is_some());
        assert_eq!(rt.scroll_offset_f64("annotations-pane").unwrap().1, 0.0);
        rt.update(|s, _| deliver_images(s));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.images.iter().flatten().count(), 2);
        assert!(rt.state.annotations.pending_jump.is_none());
        assert!(rt.scroll_offset_f64("annotations-pane").unwrap().1 > 0.0);
        let [_, pane_y, _, pane_h] = rt.presented("annotations-pane").unwrap().0;
        let [_, frame_y, _, _] = rt.presented("annotation-frame-2").unwrap().0;
        assert!(frame_y >= pane_y && frame_y < pane_y + pane_h);
    }

    #[test]
    fn a_saved_place_returns_after_the_frame_images_load() {
        for moved_by_hand in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut s = step_action_state(root.path(), false);
            s.app_w.set(390.0);
            deliver_images(&mut s);
            let mut rt = rune::Runtime::with_text(
                s,
                |s, _| {
                    let p = theme::palette(false);
                    pane(s, &theme::kit(&p), p, false, &mut Vec::new())
                },
                (390.0, 360.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let offset =
                |rt: &rune::Runtime<State>| rt.scroll_offset_f64("annotations-pane").unwrap().1;
            let [x, y, w, h] = rt.presented("annotations-pane").unwrap().0;
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            rt.wheel(x, y, -5000.0);
            rt.settle_all();
            rt.frame(0.0);
            let saved = offset(&rt);
            assert!(saved > 0.0);

            rt.update(|s, _| {
                s.annotations.selected = None;
                s.annotations.images.clear();
            });
            rt.settle_all();
            rt.frame(0.0);
            rt.update(|s, _| s.select_annotation(0));
            rt.settle_all();
            rt.frame(0.0);
            let loading = offset(&rt);
            assert!(loading > 0.0 && loading < saved - 1.0, "{loading}, {saved}");
            if moved_by_hand {
                rt.wheel(x, y, 100.0);
                rt.settle_all();
                rt.frame(0.0);
            }
            let before = offset(&rt);
            rt.update(|s, _| deliver_images(s));
            rt.settle_all();
            rt.frame(0.0);
            let expected = if moved_by_hand { before } else { saved };
            assert!((offset(&rt) - expected).abs() < 1.0);
        }
    }

    fn deliver_images(s: &mut State) {
        let capture = s.annotations.captures[0].clone();
        s.apply_annotations(Msg::Images {
            selection: s.annotations.selection.clone(),
            folder: capture.folder.clone(),
            images: images(&capture, Arc::new(|| {}), true),
            fingerprint: None,
        });
    }

    #[test]
    fn a_waiting_step_jump_is_dropped_by_another_view_or_note() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), false);
        s.annotations.selected = None;
        let open = |s: &mut State| {
            s.open_annotation_step(AnnotationRef {
                capture_id: "synthetic".into(),
                keyframe_index: 2,
                mark_number: 0,
            });
        };
        open(&mut s);
        let target = s.annotations.pending_jump.clone().unwrap().1;
        assert!(!jump_ready(&s, &target));
        s.select_annotation(0);
        assert!(s.annotations.pending_jump.is_none());

        open(&mut s);
        s.annotations.transcript = true;
        let mut rt = alternate_page_runtime(s);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.pending_jump.is_none());
        rt.update(|s, _| {
            s.annotations.transcript = false;
            deliver_images(s);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.scroll_offset_f64("annotations-pane").unwrap().1, 0.0);
    }

    #[test]
    fn picture_source_opens_its_step_after_leaving_a_review() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        let captures = s.annotations.captures.clone();
        s.annotations.review = Some(Vec::new());
        s.go_home();
        s.open_annotation_step(AnnotationRef {
            capture_id: "synthetic".into(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert!(s.annotations.loading);
        s.apply_annotations(Msg::Scanned {
            scan: Scan {
                captures: captures.clone(),
                ..Scan::default()
            },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: true,
        });
        assert_eq!(s.annotations.selected.as_ref(), Some(&captures[0].folder));
        assert_eq!(s.annotations.filmstrip_step, 1);
        assert!(s.annotations.pending_step.is_none());
    }

    #[test]
    fn a_picture_link_that_waits_for_a_scan_still_scrolls_to_its_step() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        let meeting = s.selected.clone();
        let captures = std::mem::take(&mut s.annotations.captures);
        s.annotations.filmstrip = false;
        s.open_annotation_step(AnnotationRef {
            capture_id: captures[0].data.id.clone(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert!(s.annotations.loading);
        s.apply_annotations(Msg::Scanned {
            scan: Scan {
                captures,
                ..Scan::default()
            },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: true,
        });
        assert_eq!(s.selected, meeting);
        assert_eq!(s.meeting_tab, super::super::meeting::Tab::Steps);
        assert_eq!(s.annotations.filmstrip_step, 1);
        assert_eq!(
            s.annotations
                .pending_jump
                .as_ref()
                .map(|(_, to)| to.as_str()),
            Some("annotation-frame-2")
        );
    }

    #[test]
    fn picture_source_does_not_open_after_leaving_the_page() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        s.annotations.selected = None;
        s.annotations.open = false;
        s.annotations.pending_step = Some(AnnotationRef {
            capture_id: "synthetic".into(),
            keyframe_index: 2,
            mark_number: 0,
        });
        s.resolve_annotation_step();
        assert!(s.annotations.pending_step.is_none());
        assert!(s.annotations.selected.is_none());
    }

    #[test]
    fn a_failed_scan_keeps_the_rows_it_could_not_read() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        s.annotations.selected = None;
        let folder = s.annotations.captures[0].folder.clone();
        let deliver = |s: &mut State, scan: Scan| {
            s.apply_event(Event::Annotations(Msg::Scanned {
                scan,
                roots: None,
                shortcut: None,
                disabled: false,
                can_record: true,
            }));
        };
        let failed = || Scan {
            errors: vec!["Could not read the Hex captures folder.".into()],
            unreadable_roots: vec![folder.parent().unwrap().to_owned()],
            ..Scan::default()
        };
        deliver(&mut s, failed());
        assert_eq!(s.annotations.captures.len(), 1);
        assert_eq!(s.annotations.captures[0].folder, folder);
        assert_eq!(s.annotations.errors.len(), 1);

        deliver(&mut s, Scan::default());
        assert!(s.annotations.captures.is_empty());
        let says_empty = |s: State| {
            alternate_page_runtime(s)
                .elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("No annotations yet"))
        };
        deliver(&mut s, failed());
        assert!(s.annotations.captures.is_empty());
        assert!(!says_empty(s));
    }

    #[test]
    fn marked_step_image_reads_the_fixture_frame() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let captures = annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        let capture = &captures[0];
        for frame in &capture.data.keyframes {
            marked_step_image(capture, frame).expect("marked step image");
        }
    }

    #[test]
    fn step_actions_fit_at_390_and_1280_in_light_and_dark() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = step_action_state(root.path(), false);
            s.theme_mode = if dark {
                sidenote::core::ThemeMode::Dark
            } else {
                sidenote::core::ThemeMode::Light
            };
            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (width, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            for key in [
                "annotation-step-1-task",
                "annotation-step-1-remember",
                "annotation-step-1-copy",
            ] {
                let rect = rt
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} missing at width {width}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= width + 1.0,
                    "{key} at {rect:?} overflows width {width}"
                );
                assert!(rect[2] > 0.0 && rect[3] > 0.0);
            }
        }
    }

    #[test]
    fn capture_rows_keep_focus_across_refresh_and_ignore_removed_capture() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.config.features.annotations = true;
        s.annotations.open = true;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let base =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures[0].clone();
        let mut first = base.clone();
        first.folder = root.path().join("capture-a");
        let mut newer = base;
        newer.folder = root.path().join("capture-b");
        let first_key = media::capture_key(&first);
        let newer_key = media::capture_key(&newer);
        assert_ne!(first_key, newer_key);
        let first_row = format!("annotation-row-{first_key}");
        s.annotations.captures = vec![first.clone()];

        let mut rt = alternate_page_runtime(s);
        rt.update(|_, tx| tx.focus(first_row.clone(), true));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(first_row.as_str()))
        );

        let refreshed = vec![newer, first.clone()];
        rt.update(|s, _| {
            s.apply_event(Event::Annotations(Msg::Scanned {
                scan: Scan {
                    captures: refreshed.clone(),
                    ..Scan::default()
                },
                roots: None,
                shortcut: None,
                disabled: false,
                can_record: false,
            }));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(first_row.as_str()))
        );

        rt.key(rune::KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&first.folder));

        rt.update(|s, _| {
            s.annotations.selected = None;
            s.select_annotation_key("missing-capture-key");
        });
        assert!(rt.state.annotations.selected.is_none());
    }

    #[test]
    fn a_removed_focused_capture_does_not_hand_focus_to_another() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        (s.events_tx, s.events_rx) = std::sync::mpsc::channel();
        s.config.features.annotations = true;
        s.annotations.open = true;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let base =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures[0].clone();
        let captures: Vec<Capture> = ["capture-a", "capture-b", "capture-c"]
            .into_iter()
            .map(|name| {
                let mut capture = base.clone();
                capture.folder = root.path().join(name);
                capture
            })
            .collect();
        let focused_row = format!("{ROW_KEY}{}", media::capture_key(&captures[1]));
        s.annotations.captures = captures.clone();

        let mut rt = alternate_page_runtime(s);
        let focused = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .find(|e| !e.exiting && e.focused)
                .and_then(|e| e.key.as_deref().map(str::to_owned))
        };
        rt.update(|_, tx| tx.focus(focused_row.clone(), true));
        rt.frame(0.0);
        assert_eq!(focused(&rt).as_deref(), Some(focused_row.as_str()));

        let sent = rt.state.events_tx.send(Event::Annotations(Msg::Scanned {
            scan: Scan {
                captures: vec![captures[0].clone(), captures[2].clone()],
                ..Scan::default()
            },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: false,
        }));
        assert!(sent.is_ok());
        rt.update(|s, tx| {
            super::super::apply_pending(s, false, tx);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.captures.len(), 2);
        assert_eq!(focused(&rt).as_deref(), Some("annotations-refresh"));

        let previous = SKIP_REFRESH_SPAWN.replace(true);
        rt.key(rune::KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
        SKIP_REFRESH_SPAWN.set(previous);
        assert!(rt.state.annotations.selected.is_none());
    }

    #[test]
    fn annotations_keep_scroll_and_focus_across_views_and_home() {
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.config.features.annotations = true;
        s.annotations.open = true;
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut base =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures[0].clone();
        let words = base.data.transcript.words.clone();
        for _ in 0..20 {
            base.data.transcript.words.extend_from_slice(&words);
        }
        let captures: Vec<Capture> = (0..12)
            .map(|i| {
                let mut capture = base.clone();
                capture.folder = root.path().join(format!("capture-{i}"));
                capture
            })
            .collect();
        let chosen = captures[0].clone();
        let chosen_key = media::capture_key(&chosen);
        let chosen_row = format!("annotation-row-{chosen_key}");
        let pane_width = COLUMN + 2.0 * SIDE_GUTTER;
        s.app_w.set(pane_width + nav::width(&s));
        s.annotations.captures = captures;

        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                if !s.annotations.open {
                    return el().w(COLUMN + 2.0 * SIDE_GUTTER).h(360.0);
                }
                let p = theme::palette(false);
                pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (pane_width, 360.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        let [px, py, pw, ph] = rt.presented("annotations-pane").unwrap().0;
        rt.wheel(px + pw / 2.0, py + ph / 2.0, -240.0);
        rt.frame(0.0);
        let list_offset = rt.scroll_offset_f64("annotations-pane").unwrap().1;
        assert!(list_offset > 0.0);

        rt.update(|s, _| {
            remember_opener(s, LIST_PLACE.into(), &chosen_row);
            s.select_annotation_key(&chosen_key);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.scroll_offset_f64("annotations-pane").unwrap().1, 0.0);

        rt.update(|s, _| {
            s.annotations.selected = None;
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!((rt.scroll_offset_f64("annotations-pane").unwrap().1 - list_offset).abs() < 1.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(chosen_row.as_str()))
        );

        rt.update(|s, _| {
            s.select_annotation_key(&chosen_key);
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.wheel(px + pw / 2.0, py + ph / 2.0, -200.0);
        rt.frame(0.0);
        let blocks_offset = rt.scroll_offset_f64("annotations-pane").unwrap().1;
        assert!(blocks_offset > 0.0);

        rt.update(|s, _| {
            filmstrip::show_view(s, &chosen_key, true);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.scroll_offset_f64("annotations-pane").unwrap().1, 0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(filmstrip::FILMSTRIP_TAB))
        );

        rt.update(|s, _| {
            filmstrip::show_view(s, &chosen_key, false);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!((rt.scroll_offset_f64("annotations-pane").unwrap().1 - blocks_offset).abs() < 1.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.focused && e.key.as_deref() == Some(filmstrip::BLOCKS_TAB))
        );

        rt.update(|s, _| {
            s.annotations.open = false;
        });
        rt.frame(0.0);
        rt.update(|s, _| {
            s.annotations.open = true;
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!((rt.scroll_offset_f64("annotations-pane").unwrap().1 - blocks_offset).abs() < 1.0);

        rt.update(|s, _| {
            with_place(
                &s.annotations.places,
                &capture_view_place(&chosen_key, "transcript"),
                |memory| memory.offset = 320.0,
            );
            s.annotations.transcript = true;
            queue_place_jump(s, "annotation-transcript-part-0".into());
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.pending_jump.is_none());
        let pane_rect = rt.presented("annotations-pane").unwrap().0;
        let part_rect = rt.presented("annotation-transcript-part-0").unwrap().0;
        let offset = rt.scroll_offset_f64("annotations-pane").unwrap().1;
        assert!(
            (part_rect[1] - (pane_rect[1] + 12.0)).abs() <= 1.0,
            "part top {} vs pane top {} + 12 (offset {offset})",
            part_rect[1],
            pane_rect[1]
        );
        assert!(
            (offset - 320.0).abs() > 1.0,
            "jump restored remembered offset {offset}"
        );

        rt.update(|s, _| {
            s.annotations.transcript = false;
            s.annotations.filmstrip = false;
            with_place(
                &s.annotations.places,
                &capture_view_place(&chosen_key, "blocks"),
                |memory| memory.offset = 400.0,
            );
            s.open_annotation_step(AnnotationRef {
                capture_id: chosen.data.id.clone(),
                keyframe_index: chosen.data.keyframes[0].index,
                mark_number: 0,
            });
            s.apply_annotations(Msg::Images {
                selection: s.annotations.selection.clone(),
                folder: chosen.folder.clone(),
                images: images(&chosen, Arc::new(|| {}), true),
                fingerprint: None,
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.pending_jump.is_none());
        let pane_rect = rt.presented("annotations-pane").unwrap().0;
        let frame_key = format!("annotation-frame-{}", chosen.data.keyframes[0].index);
        let frame_rect = rt.presented(&frame_key).unwrap().0;
        let offset = rt.scroll_offset_f64("annotations-pane").unwrap().1;
        assert!(
            (frame_rect[1] - (pane_rect[1] + 12.0)).abs() <= 1.0,
            "frame top {} vs pane top {} + 12 (offset {offset})",
            frame_rect[1],
            pane_rect[1]
        );
        assert!(
            (offset - 400.0).abs() > 1.0,
            "jump restored remembered offset {offset}"
        );
    }

    #[test]
    fn capture_note_frame_has_one_header_no_tab_row_and_fits_390_and_1280() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = step_action_state(root.path(), true);
            s.theme_mode = if dark {
                sidenote::core::ThemeMode::Dark
            } else {
                sidenote::core::ThemeMode::Light
            };
            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (width, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let screen_headers = elements
                .iter()
                .filter(|el| el.key.as_deref() == Some("screen-header"))
                .count();
            assert_eq!(screen_headers, 1, "width {width}, dark {dark}");
            assert!(rt.presented("annotation-header").is_some());
            assert!(rt.presented("annotation-steps").is_none());
            assert!(rt.presented("annotation-view").is_some());
            assert!(elements.iter().any(|el| {
                el.key.as_deref() == Some("annotations-back")
                    && el.help.as_deref() == Some("Back to Notes")
            }));
            for key in [
                "annotation-header",
                "annotation-title",
                "annotations-back",
                "annotation-view",
                "annotation-filmstrip-view",
            ] {
                let rect = rt
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} missing at width {width}, dark {dark}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= width + 1.0,
                    "{key} at {rect:?} overflows width {width}"
                );
                assert!(rect[2] > 0.0 && rect[3] > 0.0);
            }
            if width >= 1280.0 {
                let body = rt.presented("annotation-filmstrip-view").unwrap().0;
                assert!(body[2] <= COLUMN);
            }
        }
    }

    #[test]
    fn capture_opened_from_notes_returns_to_same_row_and_step_arrows_work() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        let mut capture = s.annotations.captures[0].clone();
        if capture.data.keyframes.len() < 2 {
            capture.data.keyframes.resize(2, Keyframe::default());
        }
        let mut other = capture.clone();
        other.folder = root.path().join("other.hexannotation");
        other.data.id = "other".into();
        other.data.created_at_ms = capture.data.created_at_ms + 60_000;
        let catalog_id = sidenote::core::note_catalog::capture_id(&capture);
        let captures = vec![other, capture];
        s.note_catalog =
            sidenote::core::note_catalog::catalog(&s.meetings, &captures, Ok(Vec::new()));
        s.note_catalog_sources.seed(captures, Vec::new());
        s.annotations.open = false;
        s.annotations.selected = None;
        s.refresh_list();
        s.cursor = 1;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);
        rt.update(|s, tx| s.open_cursor(tx));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.annotations.open);
        assert!(rt.state.annotations.selected.is_some());
        assert_eq!(
            rt.state
                .notes_return
                .as_ref()
                .map(|(id, cursor, _)| (id.as_str(), *cursor)),
            Some((catalog_id.as_str(), 1))
        );
        rt.key(rune::KeyEvent {
            key: Key::Right,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        rt.key(rune::KeyEvent {
            key: Key::Left,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);
        rt.update(close_capture_to_notes);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.page() == nav::Page::Meetings);
        assert!(rt.state.annotations.selected.is_none());
        assert_eq!(rt.state.cursor, 1);
    }

    #[test]
    fn capture_source_prefers_device_name_formats_known_sources_and_hides_empty() {
        let mut c = Capture {
            folder: PathBuf::from("synthetic/source"),
            data: annotations::Scrawl::default(),
        };
        assert_eq!(capture_source(&c), None);

        c.data.device = Some(annotations::DeviceInfo::default());
        assert_eq!(capture_source(&c), None);

        c.data.source = Some("iphone".into());
        assert_eq!(capture_source(&c).as_deref(), Some("iPhone"));

        c.data.source = Some("  custom\nfield\tdevice  ".into());
        assert_eq!(capture_source(&c).as_deref(), Some("custom field device"));

        c.data.device = Some(annotations::DeviceInfo {
            name: Some("Test phone".into()),
            model: Some("iPhone17,2".into()),
            system: Some("iOS 19.0".into()),
            app: Some("Hex".into()),
            app_short_version: Some("1.2.3".into()),
        });
        assert_eq!(capture_source(&c).as_deref(), Some("Test phone"));

        c.data.source = Some("x".repeat(200));
        c.data.device = None;
        let bounded = capture_source(&c).unwrap();
        assert_eq!(bounded.chars().count(), MAX_SOURCE_CHARS + 3);
        assert!(bounded.ends_with("..."));
    }

    #[test]
    fn missing_transcript_message_handles_absent_empty_retry_and_long_reason() {
        assert_eq!(
            missing_transcript_message(None),
            "This capture has no transcript yet."
        );
        assert_eq!(
            missing_transcript_message(Some(&annotations::MissingTranscript {
                reason: Some("   ".into()),
                retry: Some(false),
            })),
            "This capture has no transcript yet."
        );
        assert_eq!(
            missing_transcript_message(Some(&annotations::MissingTranscript {
                reason: Some("Mic muted\nduring call".into()),
                retry: None,
            })),
            "Mic muted during call"
        );
        assert_eq!(
            missing_transcript_message(Some(&annotations::MissingTranscript {
                reason: Some("Mic muted".into()),
                retry: Some(true),
            })),
            "Mic muted. Hex can try again."
        );
        let long = "a".repeat(MAX_REASON_CHARS + 50);
        let shown = missing_transcript_message(Some(&annotations::MissingTranscript {
            reason: Some(long),
            retry: Some(false),
        }));
        assert_eq!(shown.chars().count(), MAX_REASON_CHARS + 3);
        assert!(shown.ends_with("..."));
    }

    #[test]
    fn typed_note_never_reaches_approval_or_prompt() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("sample.hexannotation");
        std::fs::create_dir_all(folder.join("frames")).unwrap();
        std::fs::write(
            folder.join("annotation.json"),
            r#"{"formatVersion":1,"annotation":{"id":"sample","note":"PRIVATE-TYPED-NOTE-SENTINEL-9482","keyframes":[
                {"index":1,"file":"frames/frame-01.png","reason":"Marked"}
            ]}}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("frames/frame-01.png"),
            include_bytes!("../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
        )
        .unwrap();
        let capture = annotations::scan(root.path()).captures.pop().unwrap();
        assert_eq!(
            capture.data.note.as_deref(),
            Some("PRIVATE-TYPED-NOTE-SENTINEL-9482")
        );
        let approved = media::approve(
            &capture,
            &[ReviewFrame {
                index: 1,
                included: true,
                masks: Vec::new(),
            }],
            &root.path().join("state"),
        )
        .unwrap();
        let approval_json = std::fs::read_to_string(approved.folder.join("approval.json")).unwrap();
        let prompt = note::notebook_prompt(&approved, &[]);
        assert!(!approval_json.contains("PRIVATE-TYPED-NOTE-SENTINEL-9482"));
        assert!(!prompt.contains("PRIVATE-TYPED-NOTE-SENTINEL-9482"));
    }

    #[test]
    fn capture_details_render_and_fit_at_390_and_1280_in_light_and_dark() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = step_action_state(root.path(), true);
            s.theme_mode = if dark {
                sidenote::core::ThemeMode::Dark
            } else {
                sidenote::core::ThemeMode::Light
            };
            let capture = &mut s.annotations.captures[0];
            capture.data.keyframes.clear();
            capture.data.note = Some("Line one\nLine two".into());
            capture.data.no_screen = Some("Camera only on iPhone".into());
            capture.data.source = Some("iphone".into());
            capture.data.transcript.words.clear();
            capture.data.transcript.segments.clear();
            capture.data.transcript.text.clear();
            capture.data.transcript.missing = Some(annotations::MissingTranscript {
                reason: Some("Offline while transcribing".into()),
                retry: Some(true),
            });
            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (width, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.presented("annotation-typed-note").is_some());
            assert!(rt.presented("annotation-no-screen").is_some());
            let elements = rt.elements();
            assert!(
                elements
                    .iter()
                    .any(|el| el.text.as_deref() == Some("Your notes"))
            );
            assert!(
                elements
                    .iter()
                    .any(|el| el.text.as_deref() == Some("Line one\nLine two"))
            );
            assert!(
                elements
                    .iter()
                    .any(|el| el.text.as_deref() == Some("Camera only on iPhone"))
            );
            for key in ["annotation-typed-note", "annotation-no-screen"] {
                let rect = rt.presented(key).unwrap().0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= width + 1.0,
                    "{key} at {rect:?} overflows width {width}"
                );
            }
            rt.update(|s, _| s.annotations.transcript = true);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.presented("annotation-transcript-missing").is_some());
            assert!(rt.elements().iter().any(|el| {
                el.text.as_deref() == Some("Offline while transcribing. Hex can try again.")
            }));
        }
    }

    #[test]
    fn capture_typed_note_absent_and_long_text_are_bounded() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        s.annotations.captures[0].data.note = None;
        assert!(typed_note_section(&s.annotations.captures[0], theme::palette(false)).is_none());
        s.annotations.captures[0].data.note = Some("  \n\t ".into());
        assert!(typed_note_section(&s.annotations.captures[0], theme::palette(false)).is_none());
        let long = "n".repeat(MAX_TYPED_NOTE_CHARS + 25);
        assert_eq!(
            bounded_text(&long, MAX_TYPED_NOTE_CHARS)
                .unwrap()
                .chars()
                .count(),
            MAX_TYPED_NOTE_CHARS + 3
        );
    }

    #[test]
    fn refresh_annotations_allows_selected_busy_job_and_blocks_unselected() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        s.annotations.loading = false;
        s.annotations.review = None;
        s.annotations.busy = true;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        let prev = SKIP_REFRESH_SPAWN.replace(true);
        s.refresh_annotations();
        let started_when_selected = s.annotations.loading;
        s.annotations.loading = false;
        s.annotations.selected = None;
        s.refresh_annotations();
        let started_when_unselected = s.annotations.loading;
        SKIP_REFRESH_SPAWN.set(prev);
        assert!(started_when_selected);
        assert!(!started_when_unselected);
    }

    #[test]
    fn readable_frame_change_blocks_send_and_save() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("sample.hexannotation");
        std::fs::create_dir_all(folder.join("frames")).unwrap();
        std::fs::write(
            folder.join("annotation.json"),
            r#"{"formatVersion":1,"annotation":{"id":"sample","keyframes":[
                {"index":1,"file":"frames/frame-01.png","reason":"Marked"}
            ]}}"#,
        )
        .unwrap();
        let frame_path = folder.join("frames/frame-01.png");
        std::fs::write(
            &frame_path,
            include_bytes!("../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
        )
        .unwrap();
        let state_root = root.path().join("state");
        let capture = annotations::scan(root.path()).captures.pop().unwrap();
        let review = vec![ReviewFrame {
            index: 1,
            included: true,
            masks: Vec::new(),
        }];
        let expected = media::source_fingerprint(&capture).unwrap();
        let preview = media::prepare(&capture, &review, &state_root).unwrap();

        std::fs::write(
            &frame_path,
            include_bytes!("../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-02.png"),
        )
        .unwrap();
        let send_err = ensure_review_source_unchanged(&capture, Some(&expected)).unwrap_err();
        assert!(send_err.contains("Capture changed since review"));
        let save_err = media::approve_preview(&capture, preview, &review).unwrap_err();
        assert!(save_err.to_string().contains("Review changed"));

        let fresh = annotations::scan(root.path()).captures.pop().unwrap();
        let approved = media::approve(&fresh, &review, &state_root).unwrap();
        let saved = note::synthetic_note(&approved);
        note::save(&approved.folder, &saved).unwrap();
        media::publish_latest(&state_root, &approved).unwrap();
        std::fs::write(
            &frame_path,
            include_bytes!("../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"),
        )
        .unwrap();
        assert!(load_note(&state_root, &fresh).unwrap().is_none());
    }

    pub(super) fn meeting_with_captures(root: &std::path::Path, count: usize) -> State {
        let mut s = step_action_state(root, true);
        let id = "1700000001234-501".to_owned();
        let folder = root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"title":"Pilot review","status":"complete","created_at_ms":1700000001234,"duration_ms":60000}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Pilot review","topics":[]}"#,
        )
        .unwrap();
        let meeting = sidenote::core::Meeting::load(&folder).unwrap();
        s.meetings = vec![meeting];
        s.selected = Some(id.clone());
        s.annotations.open = false;
        let base = s.annotations.captures[0].clone();
        let mut captures = Vec::new();
        for idx in 0..count {
            let mut c = base.clone();
            c.folder = root.join(format!("cap-{idx}.hexannotation"));
            c.data.id = format!("cap-{idx}");
            c.data.created_at_ms = 1000 + (idx as i64) * 100;
            if c.data.keyframes.len() < 2 {
                c.data.keyframes.resize(2, Keyframe::default());
            }
            c.data.keyframes[0].index = 1;
            c.data.keyframes[1].index = 2;
            c.data.note = Some(format!("Note for capture {idx}"));
            captures.push(c);
        }
        s.annotations.captures = captures;
        let links_store =
            sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone());
        let note_id = sidenote::core::note_catalog::meeting_id(&id);
        for c in &s.annotations.captures {
            links_store.link(&c.data.id, &note_id).unwrap();
        }
        s.set_note_pictures_for_test(links_store.load().unwrap());
        s
    }

    #[test]
    fn meeting_steps_tab_appears_without_moving_reader_and_hosts_both_views() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        s.set_note_pictures_for_test(sidenote::core::note_pictures::NotePictures::default());
        s.meeting_tab = super::super::meeting::Tab::Summary;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("meeting-steps").is_none());

        rt.update(|s, _| {
            let store = sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone());
            s.set_note_pictures_for_test(store.load().unwrap());
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.meeting_tab, super::super::meeting::Tab::Summary);
        assert!(rt.presented("meeting-steps").is_some());

        rt.update(|s, _| s.set_meeting_tab(super::super::meeting::Tab::Steps));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("meeting-header").is_some());
        assert!(rt.presented("annotation-header").is_none());
        let headers = rt
            .elements()
            .into_iter()
            .filter(|el| el.key.as_deref() == Some("screen-header"))
            .count();
        assert_eq!(headers, 1);
        assert!(rt.presented("annotation-filmstrip-view").is_some());

        rt.update(|s, _| s.annotations.filmstrip = false);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("annotation-filmstrip-view").is_none());
        assert!(rt.presented("annotation-frame-1").is_some());
    }

    #[test]
    fn meeting_steps_two_captures_switch_without_duplicate_keys_and_guard_arrows() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 2);
        let first_folder = s.annotations.captures[0].folder.clone();
        let second_folder = s.annotations.captures[1].folder.clone();
        s.annotations.selected = Some(first_folder.clone());
        s.meeting_tab = super::super::meeting::Tab::Steps;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("meeting-capture-picker").is_some());
        for capture in &rt.state.annotations.captures {
            assert!(rt.presented(&pick_key(capture)).is_some());
        }
        let elements = rt.elements();
        let mut seen = std::collections::HashSet::new();
        for el in &elements {
            if el.key.is_some() {
                assert!(
                    seen.insert(el.path.clone()),
                    "duplicate element key: {}",
                    el.path
                );
            }
        }
        assert!(
            elements
                .iter()
                .any(|el| el.text.as_deref() == Some("Note for capture 0"))
        );
        assert!(
            !elements
                .iter()
                .any(|el| el.text.as_deref() == Some("Note for capture 1"))
        );

        let second_key = media::capture_key(&rt.state.annotations.captures[1]);
        rt.update(|s, _| s.select_annotation_key(&second_key));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&second_folder));
        let elements = rt.elements();
        assert!(
            !elements
                .iter()
                .any(|el| el.text.as_deref() == Some("Note for capture 0"))
        );
        assert!(
            elements
                .iter()
                .any(|el| el.text.as_deref() == Some("Note for capture 1"))
        );

        rt.key(rune::KeyEvent {
            key: Key::Right,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        rt.update(|s, _| s.set_meeting_tab(super::super::meeting::Tab::Summary));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: Key::Left,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        rt.update(|s, _| s.set_meeting_tab(super::super::meeting::Tab::Steps));
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.selected.as_ref(), Some(&second_folder));
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
    }

    fn pick_key(capture: &Capture) -> String {
        format!("{PICK_KEY}{}", media::capture_key(capture))
    }

    /// Focuses one capture in the picker, drops another in a scan and returns the focused key.
    fn focus_pick_then_remove(
        rt: &mut rune::Runtime<State>,
        focus: usize,
        remove: usize,
    ) -> Option<String> {
        let mut captures = rt.state.annotations.captures.clone();
        let row = pick_key(&captures[focus]);
        rt.update(|_, tx| tx.focus(row.clone(), true));
        rt.frame(0.0);
        assert_eq!(rt.presented_focus_key(), Some(row.as_str()));

        captures.remove(remove);
        let left = captures.len();
        let sent = rt.state.events_tx.send(Event::Annotations(Msg::Scanned {
            scan: Scan {
                captures,
                ..Scan::default()
            },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: false,
        }));
        assert!(sent.is_ok());
        rt.update(|s, tx| {
            super::super::apply_pending(s, false, tx);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.captures.len(), left);
        rt.presented_focus_key().map(str::to_owned)
    }

    fn picker_runtime(
        root: &std::path::Path,
        count: usize,
        selected: usize,
    ) -> rune::Runtime<State> {
        let mut s = meeting_with_captures(root, count);
        (s.events_tx, s.events_rx) = std::sync::mpsc::channel();
        s.annotations.selected = Some(s.annotations.captures[selected].folder.clone());
        s.meeting_tab = super::super::meeting::Tab::Steps;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn press_enter(rt: &mut rune::Runtime<State>) {
        rt.key(rune::KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn the_capture_picker_keeps_focus_on_its_capture_when_an_older_one_goes() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = picker_runtime(root.path(), 3, 2);
        let second = rt.state.annotations.captures[1].clone();
        let focused = focus_pick_then_remove(&mut rt, 1, 0);
        assert_eq!(focused, Some(pick_key(&second)));
        press_enter(&mut rt);
        assert_eq!(rt.state.annotations.selected, Some(second.folder));
    }

    #[test]
    fn a_removed_focused_pick_does_not_hand_focus_to_another() {
        for count in [3, 2] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = picker_runtime(root.path(), count, 0);
            let first = rt.state.annotations.captures[0].folder.clone();
            let focused = focus_pick_then_remove(&mut rt, 1, 1);
            assert_eq!(focused.as_deref(), Some("meeting-steps"));
            press_enter(&mut rt);
            assert_eq!(rt.state.annotations.selected, Some(first));
        }
    }

    #[test]
    fn arrows_past_the_first_or_last_step_stay_in_the_meeting() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        for id in ["1700000001233-500", "1700000001235-502"] {
            let mut other = s.meetings[0].clone();
            other.id = id.into();
            s.meetings.push(other);
        }
        s.view = super::super::tasks::View::Meetings;
        s.refresh_list();
        s.cursor = 1;
        s.meeting_tab = super::super::meeting::Tab::Steps;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        let last = s.annotations.captures[0].data.keyframes.len() - 1;
        let meeting = s.selected.clone();
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        for (step, key) in [(0, Key::Up), (last, Key::Down)] {
            rt.update(|s, _| s.annotations.filmstrip_step = step);
            rt.settle_all();
            rt.frame(0.0);
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.selected, meeting);
            assert_eq!(rt.state.annotations.filmstrip_step, step);
            assert_eq!(rt.state.meeting_tab, super::super::meeting::Tab::Steps);
        }
    }

    #[test]
    fn opening_steps_and_switching_meetings_selects_meeting_capture() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        let first_meeting_cap = s.annotations.captures[0].folder.clone();
        let second_id = "1700000001234-502".to_owned();
        let second_folder = root.path().join(&second_id);
        std::fs::create_dir_all(&second_folder).unwrap();
        std::fs::write(
            second_folder.join("manifest.json"),
            r#"{"title":"Second review","status":"complete","created_at_ms":1700000001235,"duration_ms":60000}"#,
        )
        .unwrap();
        std::fs::write(
            second_folder.join("english-summary.json"),
            r#"{"title":"Second review","topics":[]}"#,
        )
        .unwrap();
        s.meetings
            .push(sidenote::core::Meeting::load(&second_folder).unwrap());
        let mut second_cap = s.annotations.captures[0].clone();
        second_cap.folder = root.path().join("cap-second.hexannotation");
        second_cap.data.id = "cap-second".into();
        let second_cap_folder = second_cap.folder.clone();
        s.annotations.captures.push(second_cap);
        let mut unrelated = s.annotations.captures[0].clone();
        unrelated.folder = root.path().join("cap-unrelated.hexannotation");
        unrelated.data.id = "cap-unrelated".into();
        let unrelated_folder = unrelated.folder.clone();
        s.annotations.captures.push(unrelated);
        let links_store =
            sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone());
        links_store
            .link(
                "cap-second",
                &sidenote::core::note_catalog::meeting_id(&second_id),
            )
            .unwrap();
        s.set_note_pictures_for_test(links_store.load().unwrap());

        s.annotations.selected = Some(unrelated_folder);
        s.meeting_tab = super::super::meeting::Tab::Summary;
        s.set_meeting_tab(super::super::meeting::Tab::Steps);
        assert_eq!(s.annotations.selected.as_ref(), Some(&first_meeting_cap));

        s.selected = Some(second_id);
        s.sync_meeting_step_selection();
        assert_eq!(s.annotations.selected.as_ref(), Some(&second_cap_folder));
    }

    #[test]
    fn steps_tab_keys_work_after_leaving_a_notebook_or_note_open() {
        let leave_open: [fn(&mut State); 3] = [
            |s| s.annotations.notebooks.selected = Some("book-1".into()),
            |s| s.annotations.note_open = true,
            |s| s.annotations.review = Some(Vec::new()),
        ];
        for leave in leave_open {
            let root = tempfile::tempdir().unwrap();
            let mut s = meeting_with_captures(root.path(), 1);
            s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
            s.annotations.images = vec![Err("missing".into()); 2];
            leave(&mut s);
            s.meeting_tab = super::super::meeting::Tab::Summary;
            s.set_meeting_tab(super::super::meeting::Tab::Steps);

            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (1280.0, 2400.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.on_key = Some(super::super::on_key);
            rt.settle_all();
            rt.frame(0.0);
            rt.key(rune::KeyEvent {
                key: Key::Right,
                mods: rune::Mods::default(),
            });
            rt.frame(0.0);
            assert_eq!(rt.state.annotations.filmstrip_step, 1);
        }
    }

    #[test]
    fn note_pictures_arrival_shows_tab_and_ignores_stale_reply() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        let store = sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone());
        let loaded = store.load().unwrap();
        s.set_note_pictures_for_test(sidenote::core::note_pictures::NotePictures::default());
        s.meeting_tab = super::super::meeting::Tab::Summary;
        s.apply_annotations(Msg::NotePictures {
            seq: 2,
            result: Ok(loaded),
        });
        assert_eq!(s.meeting_tab, super::super::meeting::Tab::Summary);
        assert!(!s.meeting_pictures(&s.meetings[0].id).is_empty());

        s.apply_annotations(Msg::NotePictures {
            seq: 1,
            result: Ok(sidenote::core::note_pictures::NotePictures::default()),
        });
        assert!(!s.meeting_pictures(&s.meetings[0].id).is_empty());
    }

    #[test]
    fn meeting_steps_fit_at_390_and_1280_in_light_and_dark() {
        for (width, dark) in [
            (390.0, false),
            (390.0, true),
            (1280.0, false),
            (1280.0, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = meeting_with_captures(root.path(), 1);
            s.meeting_tab = super::super::meeting::Tab::Steps;
            s.theme_mode = if dark {
                sidenote::core::ThemeMode::Dark
            } else {
                sidenote::core::ThemeMode::Light
            };
            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (width, 900.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            let rect = rt.presented("meeting-steps-view").unwrap().0;
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= width + 1.0,
                "meeting-steps-view at {rect:?} overflows width {width}"
            );
        }
    }

    #[test]
    fn unreadable_note_pictures_hides_steps_and_keeps_store_file() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        let store_path =
            sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone()).path();
        assert!(store_path.exists());
        s.apply_annotations(Msg::NotePictures {
            seq: 1,
            result: Err("Could not read note picture links.".into()),
        });
        assert!(s.meeting_pictures(&s.meetings[0].id).is_empty());
        assert_eq!(s.annotations.status, "Could not read note picture links.");
        assert!(s.note_pictures_status().is_some());
        assert!(store_path.exists());
    }

    #[test]
    fn turning_pictures_off_hides_the_meeting_steps_tab() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        s.meeting_tab = super::super::meeting::Tab::Steps;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        for shown in [true, false, true] {
            rt.update(|s, _| s.config.features.annotations = shown);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.presented("meeting-steps").is_some(), shown);
            assert_eq!(rt.presented("meeting-steps-view").is_some(), shown);
        }
    }

    #[test]
    fn linked_capture_opens_meeting_on_steps_and_lists_once_in_notes() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        let linked = s.annotations.captures[0].clone();
        let mut unlinked = linked.clone();
        unlinked.data.id = "unlinked-cap".into();
        s.annotations.captures.push(unlinked.clone());
        s.note_catalog = sidenote::core::note_catalog::catalog(
            &s.meetings,
            &s.annotations.captures,
            Ok(Vec::new()),
        );
        s.refresh_list();
        let listed_ids: Vec<String> = s
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .filter_map(|item| match &item.kind {
                super::super::ListKind::Annotation { catalog_id, .. } => Some(catalog_id.clone()),
                _ => None,
            })
            .collect();
        assert!(!listed_ids.contains(&sidenote::core::note_catalog::capture_id(&linked)));
        assert!(listed_ids.contains(&sidenote::core::note_catalog::capture_id(&unlinked)));

        s.open_annotation_step(AnnotationRef {
            capture_id: linked.data.id.clone(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert!(!s.annotations.open);
        assert_eq!(s.meeting_tab, super::super::meeting::Tab::Steps);
        assert_eq!(s.annotations.filmstrip_step, 1);

        let meeting_id = s.meetings[0].id.clone();
        s.go_home();
        s.memory_open = true;
        s.annotations.filmstrip = false;
        s.open_annotation_step(AnnotationRef {
            capture_id: linked.data.id.clone(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert!(!s.memory_open);
        assert!(s.view == super::super::tasks::View::Meetings);
        assert_eq!(s.selected.as_ref(), Some(&meeting_id));
        assert_eq!(s.meeting_tab, super::super::meeting::Tab::Steps);
        assert_eq!(
            s.annotations
                .pending_jump
                .as_ref()
                .map(|(_, to)| to.as_str()),
            Some("annotation-frame-2")
        );

        s.open_annotation_step(AnnotationRef {
            capture_id: unlinked.data.id.clone(),
            keyframe_index: 2,
            mark_number: 0,
        });
        assert!(s.annotations.open);
    }

    #[test]
    fn unique_picture_refs_deduplicates_preserving_newest_first_order() {
        let a = AnnotationRef {
            capture_id: "cap-a".into(),
            keyframe_index: 1,
            mark_number: 0,
        };
        let b = AnnotationRef {
            capture_id: "cap-b".into(),
            keyframe_index: 2,
            mark_number: 0,
        };
        let dup_a = AnnotationRef {
            capture_id: "cap-a".into(),
            keyframe_index: 1,
            mark_number: 3,
        };
        let result = State::unique_picture_refs(vec![a.clone(), b.clone(), dup_a]);
        assert_eq!(result, vec![a, b]);
    }

    #[test]
    fn picture_link_row_distinguishes_unknown_missing_and_present_and_opens_step() {
        let root = tempfile::tempdir().unwrap();
        let s = meeting_with_captures(root.path(), 1);
        let missing = AnnotationRef {
            capture_id: "gone-cap".into(),
            keyframe_index: 1,
            mark_number: 0,
        };
        let render = |s: State| {
            let mut rt = rune::Runtime::with_text(
                s,
                |s, _| {
                    let present = AnnotationRef {
                        capture_id: s
                            .annotations
                            .captures
                            .first()
                            .map(|c| c.data.id.clone())
                            .unwrap_or_else(|| "gone-cap".into()),
                        keyframe_index: 2,
                        mark_number: 0,
                    };
                    let missing = AnnotationRef {
                        capture_id: "gone-cap".into(),
                        keyframe_index: 1,
                        mark_number: 0,
                    };
                    let p = theme::palette(false);
                    col()
                        .w_full()
                        .child(s.picture_link_row(present, "pic-present".into(), p))
                        .child(s.picture_link_row(missing, "pic-missing".into(), p))
                },
                (390.0, 400.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.settle_all();
            rt.frame(0.0);
            rt
        };

        let mut rt = render(s);
        assert!(matches!(
            rt.state.picture_link_state(&missing),
            PictureLinkState::Unknown
        ));
        let elements = rt.elements();
        let present_el = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("pic-present"))
            .unwrap();
        assert!(present_el.label.as_deref().unwrap().contains("at step 2"));
        let unknown_el = elements
            .iter()
            .find(|el| el.key.as_deref() == Some("pic-missing"))
            .unwrap();
        assert_eq!(unknown_el.label.as_deref(), Some("Open Annotation note"));
        assert!(
            !elements
                .iter()
                .any(|el| el.text.as_deref() == Some(PICTURE_MISSING_TEXT))
        );
        click_press(&mut rt, "pic-present");
        assert_eq!(rt.state.meeting_tab, super::super::meeting::Tab::Steps);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        let mut scanned_clean = rt.state;
        let folders = scanned_clean.annotations.capture_roots.clone();
        scanned_clean.apply_annotations(Msg::Scanned {
            scan: Scan {
                captures: Vec::new(),
                errors: Vec::new(),
                ..Scan::default()
            },
            roots: Some(folders),
            shortcut: None,
            disabled: false,
            can_record: true,
        });
        assert!(matches!(
            scanned_clean.picture_link_state(&missing),
            PictureLinkState::Missing
        ));
        let rt_clean = render(scanned_clean);
        assert!(
            rt_clean
                .elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(PICTURE_MISSING_TEXT))
        );

        let mut scanned_err = rt_clean.state;
        scanned_err.apply_annotations(Msg::Scanned {
            scan: Scan {
                captures: Vec::new(),
                errors: vec!["scan failed".into()],
                ..Scan::default()
            },
            roots: None,
            shortcut: None,
            disabled: false,
            can_record: true,
        });
        assert!(matches!(
            scanned_err.picture_link_state(&missing),
            PictureLinkState::Unknown
        ));
        let rt_err = render(scanned_err);
        assert!(
            !rt_err
                .elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(PICTURE_MISSING_TEXT))
        );
    }

    #[test]
    fn enter_on_a_picture_link_opens_its_step() {
        let root = tempfile::tempdir().unwrap();
        let s = meeting_with_captures(root.path(), 1);
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let reference = AnnotationRef {
                    capture_id: s.annotations.captures[0].data.id.clone(),
                    keyframe_index: 2,
                    mark_number: 0,
                };
                s.picture_link_row(reference, "pic".into(), theme::palette(false))
            },
            (390.0, 400.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.frame(0.0);
        rt.update(|_, tx| tx.focus("pic", true));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.meeting_tab, super::super::meeting::Tab::Steps);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
    }

    fn picture_links_state(root: &std::path::Path) -> (State, String) {
        let mut s = meeting_with_captures(root, 1);
        s.config.features.projects = true;
        s.meetings[0].summary.people = vec!["Jordan Patel".into(), "Alex Rivera".into()];
        s.people.prefs.people_existing_meetings = Some(Default::default());
        s.people.prefs.people_since_ms = Some(0);
        let projects = s.tasks.store.add_project("Apollo").unwrap();
        let proj_id = sidenote::core::areas::project_id("Apollo");
        s.tasks.projects = projects;
        s.areas.catalog = s.tasks.projects.area_catalog().unwrap();
        let base = s.annotations.captures[0].clone();
        s.annotations.captures.clear();
        for i in 0..4 {
            let mut c = base.clone();
            c.folder = root.join(format!("proj-cap-{i}.hexannotation"));
            c.data.id = format!("proj-cap-{i}");
            if c.data.keyframes.is_empty() {
                c.data.keyframes.push(Keyframe {
                    index: 1,
                    ..Keyframe::default()
                });
            }
            let frame_index = c.data.keyframes[0].index;
            let src = MemorySource::from_annotation_frame(&c, frame_index).unwrap();
            s.annotations.captures.push(c);
            let mut m = ManualTask {
                id: format!("p-{i}"),
                title: Some(format!("Task {i}")),
                project: Some("Apollo".into()),
                ..ManualTask::default()
            };
            set_manual_picture_source(&mut m, &src);
            s.tasks.overrides.manual.push(m);
            s.tasks.all.push(manual_task_item(
                &format!("p-{i}"),
                i,
                &format!("Task {i}"),
                "Apollo",
                Some("Jordan Patel"),
            ));
        }
        (s, proj_id)
    }

    fn manual_task_item(
        id: &str,
        index: usize,
        title: &str,
        project: &str,
        owner: Option<&str>,
    ) -> sidenote::core::TaskItem {
        sidenote::core::TaskItem {
            meeting_id: format!("manual/{id}"),
            meeting_title: String::new(),
            meeting_date: None,
            meeting_rank: 0,
            index,
            task: title.into(),
            stable_id: id.into(),
            title: title.into(),
            description: String::new(),
            status: Default::default(),
            waiting_on: None,
            waiting_label: None,
            subtasks: Vec::new(),
            team: String::new(),
            owner: owner.map(Into::into),
            due: None,
            due_date: None,
            due_default: false,
            stamp: None,
            project: project.into(),
            area_id: None,
            mine: None,
            done: false,
            edited: false,
            manual: true,
        }
    }

    #[test]
    fn project_page_caps_picture_links_hides_empty_and_resets_toggle() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, proj_id) = picture_links_state(root.path());
        s.open_project_detail(Some(proj_id));
        let mut rt_proj = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                super::super::project_workspace::pane(s, &theme::kit(&p), p, false)
            },
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt_proj.settle_all();
        rt_proj.frame(0.0);
        assert!(rt_proj.presented("project-picture-0").is_some());
        assert!(rt_proj.presented("project-picture-2").is_some());
        assert!(rt_proj.presented("project-picture-3").is_none());
        assert!(rt_proj.presented("project-pictures-toggle").is_some());
        click_press(&mut rt_proj, "project-pictures-toggle");
        assert!(rt_proj.state.project_workspace.show_all_pictures);
        assert!(rt_proj.presented("project-picture-3").is_some());
        rt_proj.update(|s, _| s.open_project_detail(Some("other-proj".into())));
        assert!(!rt_proj.state.project_workspace.show_all_pictures);

        let empty_root = tempfile::tempdir().unwrap();
        let mut empty = step_action_state(empty_root.path(), true);
        empty.config.features.projects = true;
        let projects = empty.tasks.store.add_project("Quiet").unwrap();
        let quiet_id = sidenote::core::areas::project_id("Quiet");
        empty.tasks.projects = projects;
        empty.areas.catalog = empty.tasks.projects.area_catalog().unwrap();
        empty.open_project_detail(Some(quiet_id));
        let mut rt = rune::Runtime::with_text(
            empty,
            |s, _| {
                let p = theme::palette(false);
                super::super::project_workspace::pane(s, &theme::kit(&p), p, false)
            },
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("project-pictures").is_none());
    }

    #[test]
    fn person_page_caps_pictures_filters_active_memories_and_resets_toggle() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, _) = picture_links_state(root.path());
        s.people.detail = Some(sidenote::core::people::key("Jordan Patel"));
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                super::super::people::pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("person-history-pictures").is_some());
        assert!(rt.presented("people-pane-more-pictures-0").is_some());
        assert!(rt.presented("people-pane-more-pictures-2").is_some());
        assert!(rt.presented("people-pane-more-pictures-3").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Show 1 more picture"))
        );
        click_press(&mut rt, "people-pane-more-pictures");
        assert!(rt.presented("people-pane-more-pictures-3").is_some());

        rt.update(|s, _| {
            s.people.detail = Some(sidenote::core::people::key("Alex Rivera"));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("person-history-pictures").is_none());

        rt.update(|s, _| {
            s.people.detail = Some(sidenote::core::people::key("Jordan Patel"));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("people-pane-more-pictures-3").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some("Show 1 more picture"))
        );

        rt.update(|s, _| {
            s.people.detail = Some(sidenote::core::people::key("Alex Rivera"));
        });
        rt.settle_all();
        rt.frame(0.0);

        rt.update(|s, _| {
            let active_cap = s.annotations.captures[0].clone();
            let retired_cap = s.annotations.captures[1].clone();
            let active_src = MemorySource::from_annotation_frame(
                &active_cap,
                active_cap.data.keyframes[0].index,
            )
            .unwrap();
            let retired_src = MemorySource::from_annotation_frame(
                &retired_cap,
                retired_cap.data.keyframes[0].index,
            )
            .unwrap();
            s.memory.records.push(sidenote::core::memory::MemoryRecord {
                assignment: None,
                id: "mem-active".into(),
                record_type: RecordType::Decision,
                text: Some("Active note".into()),
                project: None,
                people: vec!["Alex Rivera".into()],
                sources: vec![active_src],
                first_seen: None,
                last_confirmed: None,
                status: sidenote::core::memory::RecordStatus::Active,
                basis: sidenote::core::memory::Basis::OwnerConfirmed,
                supersedes: None,
                updated_at: "2026-12-01T00:00:00Z".into(),
                source_fingerprint: String::new(),
                source_fingerprints: Vec::new(),
            });
            s.memory.records.push(sidenote::core::memory::MemoryRecord {
                assignment: None,
                id: "mem-retired".into(),
                record_type: RecordType::Decision,
                text: Some("Retired note".into()),
                project: None,
                people: vec!["Alex Rivera".into()],
                sources: vec![retired_src],
                first_seen: None,
                last_confirmed: None,
                status: sidenote::core::memory::RecordStatus::Retired,
                basis: sidenote::core::memory::Basis::OwnerConfirmed,
                supersedes: None,
                updated_at: "2026-12-02T00:00:00Z".into(),
                source_fingerprint: String::new(),
                source_fingerprints: Vec::new(),
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.presented("person-history-pictures").is_some());
        assert!(rt.presented("people-pane-more-pictures-0").is_some());
        assert!(rt.presented("people-pane-more-pictures-1").is_none());
    }

    #[test]
    fn person_page_keeps_the_picture_of_a_done_task() {
        let root = tempfile::tempdir().unwrap();
        let (mut s, _) = picture_links_state(root.path());
        s.people.detail = Some(sidenote::core::people::key("Jordan Patel"));
        s.tasks.all[1].done = true;
        let mut rt = rune::Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                super::super::people::pane(s, &theme::kit(&p), p, false, &mut Vec::new())
            },
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let shows = |text: &str| elements.iter().any(|el| el.text.as_deref() == Some(text));
        assert!(shows("Show 1 more picture"));
        assert!(shows("Task 0"));
        assert!(!shows("Task 1"));
    }

    #[test]
    fn task_picture_ref_respects_feature_flag_and_manual_flag() {
        let root = tempfile::tempdir().unwrap();
        let mut s = step_action_state(root.path(), true);
        let capture = s.annotations.captures[0].clone();
        let mut manual = ManualTask {
            id: "t-1".into(),
            ..ManualTask::default()
        };
        let source = MemorySource::from_annotation_frame(&capture, 1).unwrap();
        set_manual_picture_source(&mut manual, &source);
        s.tasks.overrides.manual.push(manual);
        let task = manual_task_item("t-1", 0, "", "", None);
        assert!(s.task_picture_ref(&task).is_some());
        s.config.features.annotations = false;
        assert!(s.task_picture_ref(&task).is_none());
    }

    fn embedded_fixture_state(root: &std::path::Path) -> State {
        let mut s = step_action_state(root, true);
        let id = "1700000001234-504".to_owned();
        let folder = root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"title":"Fixture review","status":"complete","created_at_ms":1700000001234,"duration_ms":60000}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("english-summary.json"),
            r#"{"title":"Fixture review","topics":[]}"#,
        )
        .unwrap();
        let meeting = sidenote::core::Meeting::load(&folder).unwrap();
        s.meetings = vec![meeting];
        s.selected = Some(id.clone());
        let links_store =
            sidenote::core::note_pictures::NotePicturesStore::new(s.store.root.clone());
        links_store
            .link(
                &s.annotations.captures[0].data.id,
                &sidenote::core::note_catalog::meeting_id(&id),
            )
            .unwrap();
        s.set_note_pictures_for_test(links_store.load().unwrap());
        s.annotations.open = false;
        s.meeting_tab = super::super::meeting::Tab::Steps;
        s
    }

    #[test]
    fn embedded_step_time_opens_transcript_and_back_keeps_step_and_arrows() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        s.meeting_tab = super::super::meeting::Tab::Steps;
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 2400.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(super::super::on_key);
        rt.settle_all();
        rt.frame(0.0);

        rt.key(rune::KeyEvent {
            key: Key::Right,
            mods: rune::Mods::default(),
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);

        click_press(&mut rt, "annotation-step-time-2");
        assert!(rt.state.annotations.transcript);
        assert!(rt.presented("annotation-transcript").is_some());
        assert!(rt.presented("annotation-steps").is_some());

        click_press(&mut rt, "annotation-steps");
        assert!(!rt.state.annotations.transcript);
        assert_eq!(rt.state.annotations.filmstrip_step, 1);
        assert!(rt.presented("annotation-filmstrip-view").is_some());

        rt.key(rune::KeyEvent {
            key: Key::Left,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.filmstrip_step, 0);
    }

    #[test]
    fn embedded_copy_picture_reaches_clipboard_and_skips_after_leaving_tab() {
        for leave_tab in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let s = embedded_fixture_state(root.path());
            let clipboard = rune::clipboard::memory();
            let mut rt = rune::Runtime::with_text(
                s,
                super::super::view,
                (1280.0, 2400.0),
                rune::Env::default(),
                rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
            );
            rt.use_clipboard(&clipboard);
            rt.settle_all();
            rt.frame(0.0);

            click_press(&mut rt, "annotation-step-1-copy");
            assert!(rt.state.annotations.copy_busy.is_some());
            let event = loop {
                let event = rt.state.events_rx.recv().unwrap();
                if matches!(event, Event::Annotations(Msg::StepPicture { .. })) {
                    break event;
                }
            };
            if leave_tab {
                rt.update(|s, _| s.set_meeting_tab(super::super::meeting::Tab::Summary));
            }
            rt.update(|s, _| s.apply_event(event));
            for _ in 0..20 {
                rt.settle_all();
                rt.frame(0.05);
                if clipboard
                    .content()
                    .is_some_and(|content| content.image().is_some())
                {
                    break;
                }
            }
            let has_image = clipboard
                .content()
                .is_some_and(|content| content.image().is_some());
            assert_eq!(has_image, !leave_tab);
        }
    }

    #[test]
    fn embedded_step_status_text_shows_and_clears_on_leave() {
        let root = tempfile::tempdir().unwrap();
        let mut s = meeting_with_captures(root.path(), 1);
        s.meeting_tab = super::super::meeting::Tab::Steps;
        let mut rt = rune::Runtime::with_text(
            s,
            super::super::view,
            (1280.0, 2400.0),
            rune::Env::default(),
            rune::text::TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.update(|s, _| s.annotations.status = "Memory proposal queued.".into());
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements().iter().any(|el| {
                !el.exiting
                    && el.role == "status"
                    && el.text.as_deref() == Some("Memory proposal queued.")
            }),
            "embedded Steps view must show step action status"
        );

        rt.update(|s, _| s.set_meeting_tab(super::super::meeting::Tab::Summary));
        assert!(rt.state.annotations.status.is_empty());
    }
}
