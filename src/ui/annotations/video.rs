//! The "Screen recording" row above a capture's steps. Hex writes the file; the PC's own player
//! shows it. Every look at the disk happens on a worker.
use super::{
    Capture, CompletionGuard, El, Event, MAX_SOURCE_CHARS, Msg, Palette, State, annotations,
    bounded_text, col, el, media, one_line, pressable, roles, row, time,
};
use crate::ui::{
    icons,
    kit::tokens::{Radius, Size, Space, corner, row_height},
    meeting::Tab,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

const MISSING_TEXT: &str = "The video is no longer on this computer.";
const REFUSED_TEXT: &str = "This video cannot be opened from here.";
const OPEN_FAILED: &str = "Could not open the video.";

/// What the last look at a video file found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFile {
    Ready,
    Missing,
    /// Not a regular file, reached through a link, or not readable by this user.
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    Opened,
    Failed,
    Unusable(VideoFile),
}

pub enum Reply {
    Checked {
        seq: u64,
        files: BTreeMap<PathBuf, VideoFile>,
    },
    Opened {
        path: PathBuf,
        result: Opening,
    },
}

pub(super) struct Ui {
    seq: u64,
    files: BTreeMap<PathBuf, VideoFile>,
    opening: Option<PathBuf>,
    player: fn(&Path) -> io::Result<()>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            seq: 0,
            files: BTreeMap::new(),
            opening: None,
            player: sidenote::platform::open_video_file,
        }
    }
}

fn look(path: &Path) -> VideoFile {
    match annotations::check_video(path) {
        Ok(()) => VideoFile::Ready,
        Err(error) if error.kind() == io::ErrorKind::NotFound => VideoFile::Missing,
        Err(_) => VideoFile::Refused,
    }
}

impl State {
    /// The captures whose steps are on screen: the open one, or all of the open note's.
    fn captures_on_screen(&self) -> Vec<&Capture> {
        if self.annotations.open {
            return self
                .annotations
                .captures
                .iter()
                .filter(|c| Some(&c.folder) == self.annotations.selected.as_ref())
                .collect();
        }
        if self.meeting_tab != Tab::Steps {
            return Vec::new();
        }
        self.selected
            .as_deref()
            .map(|id| self.meeting_pictures(id))
            .unwrap_or_default()
    }

    fn videos_on_screen(&self) -> Vec<(&Capture, PathBuf)> {
        self.captures_on_screen()
            .into_iter()
            .filter_map(|c| Some((c, c.video_path()?)))
            .collect()
    }

    fn video_on_screen(&self, path: &Path) -> bool {
        self.videos_on_screen()
            .iter()
            .any(|(_, shown)| shown == path)
    }

    fn check_videos(&mut self) {
        let paths: Vec<PathBuf> = self
            .videos_on_screen()
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        let videos = &mut self.annotations.videos;
        videos.files.retain(|path, _| paths.contains(path));
        videos.seq += 1;
        let seq = videos.seq;
        let mut guard = CompletionGuard::new(
            self,
            Event::Annotations,
            Msg::Video(Reply::Checked {
                seq,
                files: BTreeMap::new(),
            }),
        );
        std::thread::spawn(move || {
            let files = paths
                .into_iter()
                .map(|path| {
                    let found = look(&path);
                    (path, found)
                })
                .collect();
            guard.finish(Msg::Video(Reply::Checked { seq, files }));
        });
    }

    /// Looks at the file again, because Hex can remove it after the row was drawn.
    fn open_video(&mut self, path: PathBuf) {
        if self.annotations.videos.opening.is_some() || rune::tooling::headless_run().is_some() {
            return;
        }
        if self.annotations.status == OPEN_FAILED {
            self.annotations.status.clear();
        }
        self.annotations.videos.opening = Some(path.clone());
        let player = self.annotations.videos.player;
        let mut guard = CompletionGuard::new(
            self,
            Event::Annotations,
            Msg::Video(Reply::Opened {
                path: path.clone(),
                result: Opening::Failed,
            }),
        );
        std::thread::spawn(move || {
            let result = match look(&path) {
                VideoFile::Ready if player(&path).is_ok() => Opening::Opened,
                VideoFile::Ready => Opening::Failed,
                unusable => Opening::Unusable(unusable),
            };
            guard.finish(Msg::Video(Reply::Opened { path, result }));
        });
    }

    pub(super) fn apply_video_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Checked { seq, files } => {
                if seq != self.annotations.videos.seq {
                    return;
                }
                for (path, found) in files {
                    if self.video_on_screen(&path) {
                        self.annotations.videos.files.insert(path, found);
                    }
                }
            }
            Reply::Opened { path, result } => {
                if self.annotations.videos.opening.as_ref() == Some(&path) {
                    self.annotations.videos.opening = None;
                }
                if !self.video_on_screen(&path) {
                    return;
                }
                match result {
                    Opening::Opened => {}
                    Opening::Failed => self.annotations.status = OPEN_FAILED.into(),
                    Opening::Unusable(found) => {
                        self.annotations.videos.files.insert(path, found);
                    }
                }
            }
        }
    }
}

/// One row for each video on screen, or None so a capture without one keeps its layout.
pub(super) fn rows(s: &State, p: Palette) -> Option<El> {
    let videos = s.videos_on_screen();
    if videos.is_empty() {
        return None;
    }
    let named = videos.len() > 1;
    let mut shown = blake3::Hasher::new();
    let mut list = col().w_full().key("annotation-videos");
    for (capture, path) in videos {
        shown.update(path.to_string_lossy().as_bytes());
        shown.update(&[0]);
        list = list.child(video_row(s, capture, path, named, p));
    }
    let check = format!("annotation-videos-check-{}", shown.finalize().to_hex());
    Some(
        list.child(
            el().key(check)
                .absolute(0.0, 0.0)
                .on_mount(|s: &mut State, _tx: &mut rune::Tx| s.check_videos()),
        ),
    )
}

fn video_row(s: &State, c: &Capture, path: PathBuf, named: bool, p: Palette) -> El {
    let found = s.annotations.videos.files.get(&path).copied();
    let ready = found == Some(VideoFile::Ready);
    let length = time(c.data.duration_ms as f64 / 1000.0);
    let summary = match c.data.marks.len() {
        0 => length,
        1 => format!("{length} · 1 mark"),
        n => format!("{length} · {n} marks"),
    };
    let words = match found {
        Some(VideoFile::Missing) => MISSING_TEXT.to_owned(),
        Some(VideoFile::Refused) => REFUSED_TEXT.to_owned(),
        Some(VideoFile::Ready) | None => format!("Screen recording · {summary}"),
    };
    let title = named
        .then(|| bounded_text(c.title(), MAX_SOURCE_CHARS))
        .flatten()
        .map(|title| one_line(&title));
    let label = match &title {
        Some(title) => format!("Open the screen recording of {title}, {summary}"),
        None => format!("Open the screen recording, {summary}"),
    };
    let (ink, icon_ink) = if ready {
        (p.ink, p.soft)
    } else {
        (p.soft, p.faint)
    };
    let line = row()
        .w_full()
        .min_h(row_height(Size::NAV))
        .gap(Space::X8)
        .items_center()
        .px(Space::X10)
        .mx(-Space::X10)
        .radius(corner(Radius::ROW))
        .child(icons::draw(&icons::MONITOR, icons::INLINE, icon_ink).a11y_hidden())
        .child(roles::SMALL.line(words, ink))
        .children(title.map(|title| {
            roles::META
                .line(title.clone(), p.faint)
                .help(title)
                .grow(1.0)
        }));
    let key = format!("annotation-video-{}", media::capture_key(c));
    if !ready {
        return line.key(key);
    }
    pressable(line)
        .key(key)
        .press_on_return()
        .label(label)
        .focus_ring(1.0, 0.0, p.line)
        .hover(p.chip)
        .focus_fill(p.chip)
        .on_press(move |s: &mut State, _tx: &mut rune::Tx| s.open_video(path.clone()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_press, meeting_with_captures};
    use super::*;
    use crate::ui::theme;
    use rune::{Env, Runtime, text::TextSystem};
    use std::time::Duration;

    const NAME: &str = "recording.mp4";
    const ROW_TEXT: &str = "Screen recording · 2:14";

    fn state(root: &Path, videos: &[Option<&str>]) -> State {
        let mut s = meeting_with_captures(root, videos.len());
        for (capture, video) in s.annotations.captures.iter_mut().zip(videos) {
            std::fs::create_dir_all(&capture.folder).unwrap();
            capture.data.duration_ms = 134_000;
            capture.data.video = video.map(str::to_owned);
            if *video == Some(NAME) {
                std::fs::write(capture.folder.join(NAME), b"synthetic").unwrap();
            }
        }
        s.annotations.selected = Some(s.annotations.captures[0].folder.clone());
        s.meeting_tab = Tab::Steps;
        s.annotations.videos.player = |path| std::fs::write(path.with_extension("played"), b"");
        s
    }

    fn runtime(s: State, width: f32) -> Runtime<State> {
        let mut rt = Runtime::with_text(
            s,
            crate::ui::view,
            (width, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.on_key = Some(crate::ui::on_key);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn apply(rt: &mut Runtime<State>, reply: Reply) {
        rt.update(|s, _| s.apply_annotations(Msg::Video(reply)));
        rt.settle_all();
        rt.frame(0.0);
    }

    fn answer(rt: &mut Runtime<State>) {
        let reply = loop {
            let event = rt
                .state
                .events_rx
                .recv_timeout(Duration::from_secs(20))
                .expect("the video worker answers");
            if let Event::Annotations(Msg::Video(reply)) = event {
                break reply;
            }
        };
        apply(rt, reply);
    }

    fn row_key(rt: &Runtime<State>, index: usize) -> String {
        let capture = &rt.state.annotations.captures[index];
        format!("annotation-video-{}", media::capture_key(capture))
    }

    fn is_button(rt: &Runtime<State>, key: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| !el.exiting && el.key.as_deref() == Some(key) && el.role == "button")
    }

    fn count(rt: &Runtime<State>, words: &str) -> usize {
        rt.elements()
            .iter()
            .filter(|el| !el.exiting && el.text.as_deref() == Some(words))
            .count()
    }

    #[test]
    fn a_present_video_waits_for_the_check_then_opens_in_the_player() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some(NAME)]), 1280.0);
        let key = row_key(&rt, 0);
        assert_eq!(count(&rt, ROW_TEXT), 1);
        assert!(!is_button(&rt, &key), "not pressable before the check");
        answer(&mut rt);
        assert_eq!(count(&rt, ROW_TEXT), 1);
        assert!(is_button(&rt, &key));

        let played = rt.state.annotations.captures[0]
            .folder
            .join("recording.played");
        click_press(&mut rt, &key);
        assert!(rt.state.annotations.videos.opening.is_some());
        answer(&mut rt);
        assert!(played.exists());
        assert!(rt.state.annotations.videos.opening.is_none());
        assert!(rt.state.annotations.status.is_empty());
    }

    #[test]
    fn a_missing_video_says_so_and_keeps_the_pictures() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some("video.mp4")]), 1280.0);
        answer(&mut rt);
        assert_eq!(count(&rt, MISSING_TEXT), 1);
        assert!(!is_button(&rt, &row_key(&rt, 0)));
        assert!(rt.presented("annotation-filmstrip-view").is_some());
    }

    #[test]
    fn a_video_deleted_after_steps_opened_is_found_missing_on_press() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some(NAME)]), 1280.0);
        answer(&mut rt);
        let folder = rt.state.annotations.captures[0].folder.clone();
        std::fs::remove_file(folder.join(NAME)).unwrap();
        let key = row_key(&rt, 0);
        click_press(&mut rt, &key);
        answer(&mut rt);
        assert_eq!(count(&rt, MISSING_TEXT), 1);
        assert!(!is_button(&rt, &key));
        assert!(!folder.join("recording.played").exists());
        assert!(rt.state.annotations.status.is_empty());
    }

    #[test]
    fn a_folder_in_place_of_the_video_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let s = state(root.path(), &[Some("video.mp4")]);
        std::fs::create_dir(s.annotations.captures[0].folder.join("video.mp4")).unwrap();
        let mut rt = runtime(s, 1280.0);
        answer(&mut rt);
        assert_eq!(count(&rt, REFUSED_TEXT), 1);
        assert!(!is_button(&rt, &row_key(&rt, 0)));
    }

    #[test]
    fn no_video_or_an_unsafe_name_shows_no_row_and_no_check() {
        for video in [None, Some("../recording.mp4")] {
            let root = tempfile::tempdir().unwrap();
            let rt = runtime(state(root.path(), &[video]), 1280.0);
            assert!(rt.presented("annotation-videos").is_none());
            assert!(rt.presented("annotation-filmstrip-view").is_some());
            assert_eq!(rt.state.annotations.videos.seq, 0);
        }
    }

    #[test]
    fn two_captures_give_two_rows_and_each_opens_its_own_file() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some(NAME), Some(NAME)]), 1280.0);
        answer(&mut rt);
        assert_eq!(count(&rt, ROW_TEXT), 2);
        let second = row_key(&rt, 1);
        assert!(is_button(&rt, &row_key(&rt, 0)) && is_button(&rt, &second));
        click_press(&mut rt, &second);
        answer(&mut rt);
        let captures = &rt.state.annotations.captures;
        assert!(!captures[0].folder.join("recording.played").exists());
        assert!(captures[1].folder.join("recording.played").exists());
    }

    #[test]
    fn a_failed_open_is_one_plain_status_line_and_can_be_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let mut s = state(root.path(), &[Some(NAME)]);
        s.annotations.videos.player = |_| Err(io::Error::other("no player"));
        let mut rt = runtime(s, 1280.0);
        answer(&mut rt);
        let key = row_key(&rt, 0);
        click_press(&mut rt, &key);
        answer(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(OPEN_FAILED) && el.role == "status")
        );
        assert!(is_button(&rt, &key));
    }

    #[test]
    fn answers_for_an_older_check_or_a_capture_no_longer_shown_are_dropped() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some(NAME)]), 1280.0);
        let path = rt.state.annotations.captures[0].folder.join(NAME);
        let seq = rt.state.annotations.videos.seq;
        let files = BTreeMap::from([(path.clone(), VideoFile::Missing)]);
        let older = Reply::Checked {
            seq: seq - 1,
            files: files.clone(),
        };
        apply(&mut rt, older);
        assert!(rt.state.annotations.videos.files.is_empty());

        rt.update(|s, _| s.set_meeting_tab(Tab::Summary));
        apply(&mut rt, Reply::Checked { seq, files });
        assert!(rt.state.annotations.videos.files.is_empty());
        let result = Opening::Failed;
        apply(&mut rt, Reply::Opened { path, result });
        assert!(rt.state.annotations.status.is_empty());
    }

    #[test]
    fn opening_steps_again_checks_the_file_again() {
        let root = tempfile::tempdir().unwrap();
        let mut rt = runtime(state(root.path(), &[Some(NAME)]), 1280.0);
        answer(&mut rt);
        let folder = rt.state.annotations.captures[0].folder.clone();
        std::fs::remove_file(folder.join(NAME)).unwrap();
        for tab in [Tab::Summary, Tab::Steps] {
            rt.update(|s, _| s.set_meeting_tab(tab));
            for _ in 0..40 {
                rt.settle_all();
                rt.frame(0.05);
            }
        }
        answer(&mut rt);
        assert_eq!(count(&rt, MISSING_TEXT), 1);
    }

    #[test]
    fn the_annotations_page_shows_only_the_open_captures_row() {
        let root = tempfile::tempdir().unwrap();
        let mut s = state(root.path(), &[Some(NAME), Some(NAME)]);
        s.annotations.open = true;
        let mut rt = runtime(s, 1280.0);
        answer(&mut rt);
        assert_eq!(count(&rt, ROW_TEXT), 1);
        assert!(is_button(&rt, &row_key(&rt, 0)));
    }

    #[test]
    fn video_row_shows_mark_count_when_marks_exist() {
        use sidenote::core::annotations::Mark;
        for (mark_count, expected) in [
            (1, "Screen recording · 2:14 · 1 mark"),
            (3, "Screen recording · 2:14 · 3 marks"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = state(root.path(), &[Some(NAME)]);
            s.annotations.captures[0].data.marks =
                (0..mark_count).map(|_| Mark::default()).collect();
            let mut rt = runtime(s, 1280.0);
            answer(&mut rt);
            assert_eq!(count(&rt, expected), 1);
            assert!(is_button(&rt, &row_key(&rt, 0)));
        }
    }

    #[test]
    fn rows_fit_at_390_and_1280_in_light_and_dark() {
        use sidenote::core::ThemeMode;
        for width in [390.0, 1280.0] {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                let root = tempfile::tempdir().unwrap();
                let mut s = state(root.path(), &[Some(NAME), Some("video.mp4")]);
                s.theme_mode = mode;
                let mut rt = runtime(s, width);
                answer(&mut rt);
                for index in 0..2 {
                    let rect = rt.presented(&row_key(&rt, index)).unwrap().0;
                    assert!(
                        rect[0] >= 0.0 && rect[0] + rect[2] <= width + 1.0,
                        "row {index} at {rect:?} overflows width {width}"
                    );
                    assert!(rect[2] > 0.0 && rect[3] >= Size::NAV);
                }
            }
        }
    }
}
