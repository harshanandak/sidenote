//! Settings card that imports finished meetings from other apps. A worker reads the source
//! and prepares the preview text, so drawing the card never touches the disk.
use super::cards;
use super::icons;
use super::kit::button::{ButtonVariant, button};
use super::kit::tokens::Space;
use super::widgets::ButtonDisabled;
use super::{Event, State, roles, theme::Palette};
use rune::{El, Tx, col, row};
use sidenote::core::import::{
    self as importers, ImportOptions, ImportPreview, MAX_CSV_BYTES, RowAction, hex_folder,
};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(super) const KEY: &str = "import-meetings";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Granola,
    Hex,
}

#[derive(Debug)]
enum Source {
    /// The text that was previewed, so a file changed since then cannot alter the import.
    Granola(String),
    Hex(PathBuf),
}

#[derive(Debug)]
pub struct Preview {
    source: Source,
    name: String,
    title: String,
    details: Vec<String>,
    new: usize,
}

#[derive(Debug)]
pub struct Done {
    imported: usize,
    failed: usize,
}

#[derive(Debug)]
pub enum Msg {
    Picked(Kind, Option<PathBuf>),
    Previewed(Result<Preview, String>),
    Imported(Result<Done, String>),
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Picking,
    Reading,
    Ready(Preview),
    Importing,
    Failed(String),
}

pub(super) struct Import {
    phase: Phase,
    pending_toast: Option<(String, bool)>,
    /// Blocks until the user answers, so it runs on the worker. Tests replace it.
    picker: fn(Kind) -> Option<PathBuf>,
}

impl Default for Import {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            pending_toast: None,
            picker: open_picker,
        }
    }
}

impl Import {
    fn busy(&self) -> bool {
        matches!(
            self.phase,
            Phase::Picking | Phase::Reading | Phase::Importing
        )
    }
}

fn open_picker(kind: Kind) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match kind {
        Kind::Granola => dialog
            .set_title("Choose a Granola CSV export")
            .add_filter("CSV", &["csv"])
            .pick_file(),
        Kind::Hex => {
            let dialog = dialog.set_title("Choose a Hex folder");
            match hex_folder::detect() {
                Some(folder) => dialog.set_directory(folder),
                None => dialog,
            }
            .pick_folder()
        }
    }
}

fn meetings(n: usize) -> String {
    format!("{n} {}", if n == 1 { "meeting" } else { "meetings" })
}

fn title(new: usize) -> String {
    if new == 0 {
        "Nothing new to import".into()
    } else {
        format!("{} ready to import", meetings(new))
    }
}

/// One line for each count that is not zero.
fn details<const N: usize>(counts: [(usize, &str); N]) -> Vec<String> {
    counts
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, text)| format!("{} {text}", meetings(n)))
        .collect()
}

fn read_csv(path: &Path) -> io::Result<String> {
    let invalid = |text: &str| io::Error::new(io::ErrorKind::InvalidData, text);
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_CSV_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CSV_BYTES {
        return Err(invalid("the file is larger than 32 MB"));
    }
    String::from_utf8(bytes).map_err(|_| invalid("the file is not UTF-8 text"))
}

/// The importer counts deleted meetings as skipped too, so they are taken out of that line.
fn granola_details(preview: &ImportPreview) -> Vec<String> {
    let count = |action| preview.rows.iter().filter(|r| r.action == action).count();
    let deleted = count(RowAction::Suppressed);
    let mut lines = details([
        (count(RowAction::DuplicateExisting), "already in Sidenote"),
        (count(RowAction::DuplicateInBatch), "repeated in this file"),
        (deleted, "deleted in Sidenote, left out"),
    ]);
    match preview.skipped_count.saturating_sub(deleted) {
        0 => {}
        1 => lines.push("1 row empty or not usable".into()),
        n => lines.push(format!("{n} rows empty or not usable")),
    }
    lines
}

fn hex_details(preview: &hex_folder::Preview) -> Vec<String> {
    use hex_folder::Action;
    details([
        (
            preview.count(Action::AlreadyImported),
            "already in Sidenote",
        ),
        (
            preview.count(Action::Deleted),
            "deleted in Sidenote, left out",
        ),
        (preview.unfinished, "not finished"),
        (preview.unreadable, "could not be read"),
    ])
}

fn preview(kind: Kind, path: PathBuf, store: &Path, state: &Path) -> io::Result<Preview> {
    let name = path.display().to_string();
    let (source, new, details) = match kind {
        Kind::Granola => {
            let csv = read_csv(&path)?;
            let found = importers::preview_granola_csv_in(&csv, store, Some(state))?;
            let lines = granola_details(&found);
            (Source::Granola(csv), found.new_count, lines)
        }
        Kind::Hex => {
            let found = hex_folder::preview(&path, store, state)?;
            let lines = hex_details(&found);
            let new = found.count(hex_folder::Action::New);
            (Source::Hex(path), new, lines)
        }
    };
    Ok(Preview {
        source,
        name,
        title: title(new),
        details,
        new,
    })
}

fn import(source: &Source, store: &Path, state: &Path) -> io::Result<Done> {
    Ok(match source {
        Source::Granola(csv) => {
            let options = ImportOptions {
                index_memory: false,
                state_dir: Some(state.to_owned()),
            };
            Done {
                imported: importers::import_granola_csv(csv, store, &options)?
                    .imported_ids
                    .len(),
                failed: 0,
            }
        }
        Source::Hex(path) => {
            let report = hex_folder::import(path, store, state)?;
            Done {
                imported: report.imported.len(),
                failed: report.failed.len(),
            }
        }
    })
}

impl State {
    fn import_worker(&self, work: impl FnOnce(&Path, &Path) -> Msg + Send + 'static) {
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        let store = sidenote::core::meetings_dir();
        let state = self.store.root.clone();
        std::thread::spawn(move || {
            let _ = events.send(Event::Import(work(&store, &state)));
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn pick_import(&mut self, kind: Kind) {
        if self.import.busy() {
            return;
        }
        self.import.phase = Phase::Picking;
        let picker = self.import.picker;
        self.import_worker(move |_, _| Msg::Picked(kind, picker(kind)));
    }

    fn preview_import(&mut self, kind: Kind, path: PathBuf) {
        self.import.phase = Phase::Reading;
        self.import_worker(move |store, state| {
            let name = path.display().to_string();
            Msg::Previewed(
                preview(kind, path, store, state)
                    .map_err(|e| format!("Could not read {name}: {e}.")),
            )
        });
    }

    fn confirm_import(&mut self) {
        match std::mem::take(&mut self.import.phase) {
            Phase::Ready(preview) if preview.new > 0 => {
                self.import.phase = Phase::Importing;
                self.import_worker(move |store, state| {
                    Msg::Imported(import(&preview.source, store, state).map_err(|e| {
                        format!("The import stopped: {e}. Import again to add the rest.")
                    }))
                });
            }
            phase => self.import.phase = phase,
        }
    }

    /// Refreshes after a stopped import too, because it can still have added meetings.
    pub(super) fn import_event(&mut self, msg: Msg) {
        self.import.phase = match msg {
            Msg::Picked(kind, Some(path)) => return self.preview_import(kind, path),
            Msg::Picked(_, None) => Phase::Idle,
            Msg::Previewed(Ok(preview)) => Phase::Ready(preview),
            Msg::Previewed(Err(error)) => Phase::Failed(error),
            Msg::Imported(result) => {
                self.request_refresh();
                match result {
                    Ok(done) => {
                        self.import.pending_toast =
                            (done.imported > 0 || done.failed == 0).then(|| {
                                (
                                    format!("Imported {}", meetings(done.imported)),
                                    done.failed > 0,
                                )
                            });
                        if done.failed > 0 {
                            Phase::Failed(format!(
                                "{} could not be imported. Import again to retry.",
                                meetings(done.failed)
                            ))
                        } else {
                            Phase::Idle
                        }
                    }
                    Err(error) => Phase::Failed(error),
                }
            }
        };
    }

    /// Shows the result once no toast is up. True when the window must draw again.
    pub(super) fn import_tick(&mut self, tx: &mut Tx) -> bool {
        if !self.toast_slot_free() {
            return false;
        }
        let Some((text, warning)) = self.import.pending_toast.take() else {
            return false;
        };
        self.show_toast(text, tx);
        self.toast_warning = warning;
        true
    }
}

fn source_row(s: &State, kind: Kind, p: Palette) -> El {
    let (key, name, help, choose, label, icon) = match kind {
        Kind::Granola => (
            "import-granola",
            "Granola",
            "Add meetings from a Granola CSV export.",
            "Choose file",
            "Choose a Granola CSV export",
            &icons::FILE_TEXT,
        ),
        Kind::Hex => (
            "import-hex",
            "Hex",
            "Copy finished meetings from a Hex folder. The folder is not changed.",
            "Choose folder",
            "Choose a Hex folder",
            &icons::FOLDER,
        ),
    };
    cards::row_shell()
        .flex_wrap()
        .px(Space::X16)
        .py(Space::X11)
        .gap(Space::X12)
        .child(icons::draw(icon, Space::X18, p.soft))
        .child(cards::copy(roles::NAME.wrap(name, p.ink), help, p))
        .child(
            button(choose, ButtonVariant::Neutral, p)
                .key(key)
                .label(label)
                .button_disabled(s.import.busy())
                .on_press(move |s: &mut State| s.pick_import(kind)),
        )
}

fn status(s: &State, p: Palette) -> Option<El> {
    let body = col()
        .w_full()
        .min_w(Space::X0)
        .px(Space::X16)
        .py(Space::X12)
        .gap(Space::X4);
    let line = |text: &'static str| roles::SMALL.wrap(text, p.soft).role("status");
    Some(match &s.import.phase {
        Phase::Idle | Phase::Picking => return None,
        Phase::Reading => body.child(line("Reading meetings\u{2026}")),
        Phase::Importing => body.child(line("Importing meetings\u{2026}")),
        Phase::Failed(error) => body.child(
            roles::SMALL
                .wrap(error.as_str(), p.warn)
                .wrap_anywhere()
                .key("import-error")
                .role("alert"),
        ),
        Phase::Ready(preview) => body
            .key("import-preview")
            .child(
                roles::NAME
                    .wrap(preview.title.as_str(), p.ink)
                    .role("status"),
            )
            .child(
                roles::META
                    .wrap(preview.name.as_str(), p.soft)
                    .wrap_anywhere(),
            )
            .children(
                preview
                    .details
                    .iter()
                    .map(|text| roles::SMALL.wrap(text.as_str(), p.soft)),
            )
            .child(
                row()
                    .pt(Space::X8)
                    .gap(Space::X8)
                    .children((preview.new > 0).then(|| {
                        button("Import", ButtonVariant::Primary, p)
                            .key("import-confirm")
                            .on_press(|s: &mut State| s.confirm_import())
                    }))
                    .child(
                        button(
                            if preview.new > 0 { "Cancel" } else { "Done" },
                            ButtonVariant::Ghost,
                            p,
                        )
                        .key("import-cancel")
                        .on_press(|s: &mut State| s.import.phase = Phase::Idle),
                    ),
            ),
    })
}

pub(super) fn section(s: &State, p: Palette) -> El {
    col()
        .w_full()
        .min_w(Space::X0)
        .child(source_row(s, Kind::Granola, p))
        .child(source_row(s, Kind::Hex, p))
        .children(status(s, p))
}

/// A synthetic preview for the render harness.
pub(super) fn scene(s: &mut State) {
    s.import.phase = Phase::Ready(Preview {
        source: Source::Granola(String::new()),
        name: "granola-export.csv".into(),
        title: title(12),
        details: details([
            (5, "already in Sidenote"),
            (1, "deleted in Sidenote, left out"),
        ]),
        new: 12,
    });
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
