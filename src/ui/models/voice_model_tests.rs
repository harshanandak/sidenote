//! The voice model under "Tell speakers apart", through the real Settings page. Nothing here
//! reaches the network: installs go to a channel and files live in a temporary folder.
use super::*;
use crate::ui::hex::settings::{Page, navigate, tests::settings_runtime};
use std::{sync::mpsc, time::Duration};

const ID: &str = VOICE_MODEL_ID;
const TOGGLE: &str = "label-speakers-toggle";
const HELP: &str = "After a recording ends, Sidenote separates the other voices and calls them Speaker 1, Speaker 2 and so on. This happens on this PC. It doesn\u{2019}t save or send a voiceprint of anyone.";
const DAMAGED: &str = "Needed to tell speakers apart. The copy on this PC is incomplete or damaged. Download it again, 28 MB. Until then, the other side is called Them.";
const MISSING: &str = "Needed to tell speakers apart. Not downloaded, 28 MB. Until then, the other side is called Them.";

struct Screen {
    rt: rune::Runtime<State>,
    installs: mpsc::Receiver<&'static str>,
    _paths: crate::test_paths::Scoped,
}

fn page(root: &Path, on: bool, width: f32) -> Screen {
    page_with_models_in(root, Path::new(""), on, width)
}

/// `folder` is the `pipeline.model_state_dir` setting. The first save
/// scans every meeting, so the page has its own folders, away from tests running beside it.
fn page_with_models_in(root: &Path, folder: &Path, on: bool, width: f32) -> Screen {
    let paths = crate::test_paths::scoped();
    let mut state = State::new();
    state.config = sidenote::core::Config::default();
    state.config.label_speakers = on;
    state.config.pipeline.model_state_dir = folder.to_path_buf();
    state.store.root = root.to_path_buf();
    state.models = Models::load(root, &state.config);
    let (tx, installs) = mpsc::channel();
    state.models.install_fixture = Some(tx);
    state.open_hex();
    state.hex.native_recorder = None;
    navigate(&mut state, Page::Hex, 3);
    let rt = settings_runtime(state, (width, 1000.0));
    Screen {
        rt,
        installs,
        _paths: paths,
    }
}

impl Screen {
    fn redraw(&mut self) {
        self.rt.invalidate();
        self.rt.settle_all();
        self.rt.frame(0.0);
    }

    fn has(&self, key: &str) -> bool {
        let elements = self.rt.elements();
        elements
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key))
    }

    fn says(&self, words: &str) -> bool {
        let elements = self.rt.elements();
        elements
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(words))
    }

    fn tap(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.redraw();
    }

    /// Which of the model's Download, Cancel and Remove buttons show.
    fn buttons(&self) -> [bool; 3] {
        ["download", "cancel", "remove"].map(|what| self.has(&format!("model-{what}-{ID}")))
    }

    fn finish(&mut self) {
        loop {
            let event = self
                .rt
                .state
                .events_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            let done = matches!(&event, Event::Models(Msg::Finished(id, _)) if *id == ID);
            self.rt.state.apply_event(event);
            if done {
                break;
            }
        }
        self.redraw();
    }
}

/// A file of the right size, with the receipt a finished download leaves unless `damaged`.
fn put_model(root: &Path, damaged: bool) {
    let file = &model_catalog::model(ID).unwrap().files[0];
    let dir = root.join("models").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    let saved = std::fs::File::create(dir.join(file.name)).unwrap();
    saved.set_len(file.bytes).unwrap();
    drop(saved);
    if !damaged {
        let receipt = serde_json::to_vec(&[(file.name, file.sha256, file.bytes)]).unwrap();
        std::fs::write(dir.join("installed.json"), receipt).unwrap();
    }
}

#[test]
fn speakers_switch_is_off_saves_both_ways_and_downloads_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut page = page(root.path(), false, 1334.0);
    assert!(!page.rt.state.config.label_speakers, "off by default");
    assert!(!page.has("voice-model-row"));
    for on in [true, false] {
        page.tap(TOGGLE);
        assert_eq!(page.rt.state.config.label_speakers, on);
        let saved = sidenote::core::Config::load_in(root.path()).unwrap();
        assert_eq!(saved.label_speakers, on);
        assert_eq!(page.rt.state.feature_error, None);
        assert_eq!(page.has("voice-model-row"), on);
        assert!(page.rt.state.models.jobs.is_empty());
        assert!(page.rt.state.models.progress.is_empty());
        assert!(page.installs.try_recv().is_err(), "a download started");
    }
}

#[test]
fn speakers_switch_stays_off_when_the_save_fails() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("config.json")).unwrap();
    let mut page = page(root.path(), false, 1334.0);
    page.tap(TOGGLE);
    assert!(!page.rt.state.config.label_speakers);
    assert!(page.says("Could not save recorder settings. Try again."));
}

#[test]
fn speakers_help_shows_without_pointing_at_it() {
    for width in [390.0, 1334.0] {
        let root = tempfile::tempdir().unwrap();
        let page = page(root.path(), false, width);
        let elements = page.rt.elements();
        let text = elements
            .iter()
            .find(|e| !e.exiting && e.text.as_deref() == Some(HELP))
            .unwrap_or_else(|| panic!("no help at {width}"));
        assert!(text.opacity > 0.9 && text.rect[2] > 0.0 && text.rect[3] > 0.0);
        assert!(text.rect[0] >= 0.0 && text.rect[0] + text.rect[2] <= width);
    }
}

#[test]
fn only_a_press_downloads_the_voice_model() {
    let root = tempfile::tempdir().unwrap();
    let mut page = page(root.path(), true, 1334.0);
    assert!(page.says(MISSING));
    assert!(page.says("Download (28 MB)"));
    assert_eq!(page.buttons(), [true, false, false]);
    assert!(page.installs.try_recv().is_err());
    page.tap(&format!("model-download-{ID}"));
    page.finish();
    assert_eq!(page.installs.try_recv(), Ok(ID));
    assert!(page.installs.try_recv().is_err(), "it started twice");
}

#[test]
fn a_running_download_shows_progress_and_can_be_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let mut page = page(root.path(), true, 1334.0);
    let cancel = Arc::new(AtomicBool::new(false));
    let models = &mut page.rt.state.models;
    let job = Job {
        cancel: cancel.clone(),
        worker: thread::spawn(|| {}),
        action: Action::Install,
    };
    models.jobs.insert(ID, job);
    let progress = Progress {
        downloaded: 5_000_000,
        total: 28_281_165,
        phase: Phase::Downloading,
    };
    models.progress.insert(ID, progress);
    page.redraw();
    assert!(page.says("Downloading: 5.0 / 28.3 MB"));
    assert_eq!(page.buttons(), [false, true, false]);

    page.rt.state.config.label_speakers = false;
    page.redraw();
    assert_eq!(page.buttons(), [false, true, false], "switch off");
    page.tap(&format!("model-cancel-{ID}"));
    assert!(cancel.load(Ordering::Relaxed));
    assert!(page.says("Cancelling: 5.0 / 28.3 MB"));
}

#[test]
fn a_failed_download_says_so_and_offers_another() {
    let root = tempfile::tempdir().unwrap();
    let mut page = page(root.path(), true, 1334.0);
    let failed = Err(std::io::Error::other("Connection failed"));
    page.rt
        .state
        .apply_event(Event::Models(Msg::Finished(ID, failed)));
    page.redraw();
    assert!(page.says("Connection failed"));
    assert!(page.says("Download again (28 MB)"));
    assert_eq!(page.buttons(), [true, false, false]);
}

#[test]
fn a_damaged_voice_model_says_so_and_offers_another() {
    let root = tempfile::tempdir().unwrap();
    put_model(root.path(), true);
    let page = page(root.path(), true, 1334.0);
    assert!(page.says(DAMAGED));
    assert!(page.says("Download again (28 MB)"));
    assert_eq!(page.buttons(), [true, false, true]);
}

#[test]
fn a_downloaded_voice_model_can_be_removed_with_the_switch_off() {
    let root = tempfile::tempdir().unwrap();
    put_model(root.path(), false);
    let mut page = page(root.path(), false, 1334.0);
    assert!(page.says("Downloaded. Uses 28 MB on this PC."));
    assert_eq!(page.buttons(), [false, false, true]);
    page.tap(&format!("model-remove-{ID}"));
    page.finish();
    assert!(!root.path().join("models").join(ID).exists());
    assert!(!page.has("voice-model-row"));
    assert!(page.rt.state.models.errors.is_empty());
}

/// The recorder looks in `pipeline.model_state_dir`, or in the state folder when that is empty.
#[test]
fn the_voice_model_is_read_and_removed_where_the_recorder_looks() {
    for configured in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let (folder, used, unused) = if configured {
            (other.path(), other.path(), root.path())
        } else {
            (Path::new(""), root.path(), other.path())
        };
        put_model(unused, false);
        let page = page_with_models_in(root.path(), folder, true, 1334.0);
        assert!(page.says(MISSING), "configured: {configured}");

        put_model(used, false);
        let mut page = page_with_models_in(root.path(), folder, true, 1334.0);
        assert!(page.says("Downloaded. Uses 28 MB on this PC."));
        page.tap(&format!("model-remove-{ID}"));
        page.finish();
        assert!(!used.join("models").join(ID).exists());
        assert!(unused.join("models").join(ID).exists());
        assert!(page.says(MISSING));
        assert!(page.rt.state.models.errors.is_empty());
    }
}

#[test]
fn the_voice_model_is_in_no_speech_model_list() {
    assert!(model_catalog::catalog().iter().all(|m| m.id != ID));
    assert!(!model_catalog::PROVISIONAL_DEFAULT_IDS.contains(&ID));
    assert!(!model_catalog::CPU_LANGUAGE_PACKS.contains(&ID));
    crate::test_paths::isolate();
    let lists: [fn(&State, &mut rune::Cx<State>) -> El; 2] = [
        |s, _| view(s, crate::ui::theme::palette(false), rune::el()),
        |s, _| advanced(s, crate::ui::theme::palette(false)),
    ];
    for list in lists {
        let mut state = State::new();
        state.config = sidenote::core::Config::default();
        state.config.features.indic_engine = true;
        state.config.label_speakers = true;
        state.models = Models::default();
        state.models.installed.insert(ID);
        state.models.errors.insert(ID, "Connection failed".into());
        assert!(!state.models.any_gguf_installed());
        let mut rt = rune::Runtime::new(state, list, (1200.0, 1000.0), rune::Env::default());
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .all(|e| !e.key.as_deref().is_some_and(|key| key.contains(ID))
                    && !e.text.as_deref().is_some_and(|text| text.contains("CAM++")))
        );
    }
}
