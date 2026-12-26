use super::*;
use crate::ui::kit::line_input::LineInput;
use crate::ui::widgets::ButtonDisabled;
use rune_kit::TextInput;
use serde_json::{Value, json};
use sidenote::core::annotations::{
    notebook::{self, Document, Input, Notebook},
    share,
};
#[derive(Default)]
pub(super) struct Ui {
    pub books: Vec<Notebook>,
    pub selected: Option<String>,
    pub meta: bool,
    pub title: TextEdit,
    pub purpose: TextEdit,
    pub add: bool,
    pub picker: Option<Capture>,
    pub error: Option<String>,
    pub loaded: bool,
    pub note_open: bool,
    pub pending: Option<String>,
    pub editing: BTreeMap<String, TextEdit>,
    pub images: BTreeMap<String, Image>,
    pub images_seq: u64,
    pub dragging: Option<String>,
    pub shared: Option<PathBuf>,
}
impl State {
    pub(super) fn load_notebooks(&mut self) {
        match notebook::list(&self.store.root) {
            Ok(books) => {
                self.annotations.notebooks.books = books;
                self.annotations.notebooks.error = None;
                self.annotations.notebooks.loaded = true;
                self.load_book_images();
                self.prune_dragging();
            }
            Err(e) => {
                self.annotations.notebooks.error = Some(e.to_string());
            }
        }
    }
    fn prune_dragging(&mut self) {
        if let Some(drag) = self.annotations.notebooks.dragging.clone()
            && self.book_capture_pos(&drag).is_none()
        {
            self.annotations.notebooks.dragging = None;
        }
    }
    /// None after a failed read: the kept copies may be older than the files.
    pub(super) fn book(&self) -> Option<&Notebook> {
        if self.annotations.notebooks.error.is_some() {
            return None;
        }
        let id = self.annotations.notebooks.selected.as_ref()?;
        self.annotations
            .notebooks
            .books
            .iter()
            .find(|b| &b.id == id)
    }
    fn persist_book(&mut self, b: Notebook) -> bool {
        if !self.config.features.annotations {
            return false;
        }
        if self.annotations.notebooks.error.is_some() {
            self.annotations.status =
                "Sidenote could not read your notebooks, so nothing was changed. Try again.".into();
            return false;
        }
        if let Err(e) = notebook::save(&self.store.root, &b) {
            self.annotations.status = e.to_string();
            return false;
        }
        if let Some(old) = self
            .annotations
            .notebooks
            .books
            .iter_mut()
            .find(|v| v.id == b.id)
        {
            *old = b;
        } else {
            self.annotations.notebooks.books.insert(0, b);
        }
        self.prune_dragging();
        true
    }
    pub(in crate::ui) fn open_notebook(&mut self, id: &str) {
        if !self.config.features.annotations {
            return;
        }
        self.cancel_annotation_note();
        self.annotations.selected = None;
        self.annotations.review = None;
        self.annotations.note_open = false;
        self.annotations.notebooks.selected = Some(id.into());
        self.annotations.notebooks.note_open = false;
        self.annotations.notebooks.pending = None;
        self.annotations.notebooks.meta = false;
        self.annotations.notebooks.add = false;
        self.annotations.notebooks.picker = None;
        self.annotations.notebooks.editing.clear();
        self.annotations.notebooks.shared = None;
        self.annotations.status.clear();
        self.load_book_images();
    }
    fn new_notebook(&mut self) {
        let mut b = Notebook::new("Untitled notebook");
        if let Some(c) = self.annotations.notebooks.picker.take() {
            b.add(&c);
        }
        let id = b.id.clone();
        if self.persist_book(b) {
            self.open_notebook(&id);
            self.edit_notebook_metadata();
        }
    }
    fn edit_notebook_metadata(&mut self) {
        let Some(b) = self.book().cloned() else {
            return;
        };
        self.annotations.notebooks.title = TextEdit::new(&b.title);
        self.annotations.notebooks.purpose = TextEdit::new(&b.purpose);
        self.annotations.notebooks.meta = true;
    }
    fn save_notebook_metadata(&mut self) {
        let Some(mut b) = self.book().cloned() else {
            return;
        };
        b.title = self.annotations.notebooks.title.text.trim().into();
        b.purpose = self
            .annotations
            .notebooks
            .purpose
            .text
            .trim()
            .replace(['\r', '\n'], " ");
        b.revision += 1;
        if self.persist_book(b) {
            self.annotations.notebooks.meta = false;
        }
    }
    fn add_book_capture(&mut self, key: &str) {
        let Some(c) = self
            .annotations
            .captures
            .iter()
            .find(|c| media::capture_key(c) == key)
            .cloned()
        else {
            return;
        };
        let Some(mut b) = self.book().cloned() else {
            return;
        };
        if b.add(&c) {
            self.persist_book(b);
        }
    }
    fn book_capture_pos(&self, key: &str) -> Option<(usize, usize)> {
        let b = self.book()?;
        let index = b.captures.iter().position(|r| r.key == key)?;
        Some((index, b.captures.len()))
    }
    fn move_book_capture(&mut self, index: usize, target: usize) {
        let Some(mut b) = self.book().cloned() else {
            return;
        };
        if b.reorder(index, target) {
            self.persist_book(b);
        }
    }
    fn move_book_capture_by_key(&mut self, key: &str, delta: isize) {
        let Some((index, count)) = self.book_capture_pos(key) else {
            return;
        };
        let target = (index as isize + delta).clamp(0, count.saturating_sub(1) as isize) as usize;
        self.move_book_capture(index, target);
    }
    fn remove_book_capture(&mut self, key: &str) {
        let Some((index, _)) = self.book_capture_pos(key) else {
            return;
        };
        let Some(mut b) = self.book().cloned() else {
            return;
        };
        if b.remove(index) {
            self.persist_book(b);
        }
    }
    pub(super) fn choose_notebook_for_capture(&mut self) {
        let c = self
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == self.annotations.selected.as_ref())
            .cloned();
        self.load_notebooks();
        self.annotations.notebooks.picker = c;
    }
    fn add_to_chosen_notebook(&mut self, id: &str) {
        let Some(c) = self.annotations.notebooks.picker.clone() else {
            return;
        };
        let Some(mut b) = self
            .annotations
            .notebooks
            .books
            .iter()
            .find(|b| b.id == id)
            .cloned()
        else {
            return;
        };
        b.add(&c);
        if self.persist_book(b) {
            self.open_notebook(id);
        }
    }
    pub(super) fn continue_notebook(&mut self) {
        if let Some(id) = self.annotations.notebooks.pending.take() {
            self.open_notebook(&id);
            self.write_notebook_note();
        }
    }
    fn write_notebook_note(&mut self) {
        let Some(book) = self.book().cloned() else {
            return;
        };
        if book.captures.is_empty() {
            self.annotations.status = "Add captures before writing the notebook note.".into();
            return;
        }
        let options = match self.annotation_options() {
            Ok(o) => o,
            Err(e) => {
                self.annotations.status = e;
                return;
            }
        };
        let mut inputs = Vec::new();
        for reference in &book.captures {
            let c = match annotations::read_capture(&reference.folder) {
                Ok(c) => c,
                Err(_) => {
                    self.annotations.status = format!(
                        "{} is unavailable. Remove it or restore its files.",
                        reference.title
                    );
                    return;
                }
            };
            match notebook::load_capture_note(&self.store.root, &c) {
                Ok(Some((approved, note))) => inputs.push(Input {
                    key: reference.key.clone(),
                    approved,
                    note,
                }),
                Ok(None) | Err(_) => {
                    self.annotations.notebooks.pending = Some(book.id.clone());
                    self.annotations.notebooks.selected = None;
                    let index = if let Some(i) = self
                        .annotations
                        .captures
                        .iter()
                        .position(|v| v.folder == c.folder)
                    {
                        i
                    } else {
                        self.annotations.captures.push(c);
                        self.annotations.captures.len() - 1
                    };
                    self.select_annotation(index);
                    self.annotations.status="Review and approve this capture first. The notebook continues after its note is saved.".into();
                    return;
                }
            }
        }
        if rune::tooling::headless_run().is_some() {
            return;
        }
        let ticket = self.begin_annotation_note();
        let id = ticket.id;
        self.annotations.stream.clear();
        self.annotations.notebooks.note_open = true;
        self.annotations.status =
            "Writing the notebook note from existing annotation notes...".into();
        let folder = self
            .store
            .root
            .join("annotations/notebooks/jobs")
            .join(format!("{}-{id}", book.id));
        let _ = self.spawn_annotation_note(id, move |guard| {
            let result =
                generation::run_notebook(&book, &inputs, &options, &folder, &ticket, |text| {
                    guard.send(Msg::NotebookDelta { id, text });
                });
            guard.finish(Msg::NotebookReady {
                id,
                book_id: book.id,
                revision: book.revision,
                result,
            });
        });
    }
    pub(super) fn apply_notebook_ready(
        &mut self,
        book_id: String,
        revision: u64,
        result: Result<Document, String>,
    ) {
        self.annotations.busy = false;
        match result {
            Ok(doc) => {
                let Some(mut book) = self
                    .annotations
                    .notebooks
                    .books
                    .iter()
                    .find(|b| b.id == book_id)
                    .cloned()
                else {
                    return;
                };
                if book.revision != revision {
                    self.annotations.status =
                        "Notebook changed while writing. Write the note again.".into();
                    return;
                }
                book.note = Some(doc);
                book.note_revision = revision;
                if self.persist_book(book) {
                    self.load_book_images();
                    self.annotations.status = "Notebook note saved on this PC.".into();
                }
            }
            Err(e) => self.annotations.status = e,
        }
    }
<<<<<<< f1652e3d3c24f0059b647117b55b885276d8ca98
    pub(in crate::ui) fn load_book_images(&mut self) {
        self.annotations.notebooks.images.clear();
        self.annotations.notebooks.images_seq =
            self.annotations.notebooks.images_seq.wrapping_add(1);
        let Some((book_id, doc)) = self
            .book()
            .and_then(|b| b.note.as_ref().map(|note| (b.id.clone(), note.clone())))
        else {
            return;
        };
        let wake = self.waker.clone().unwrap_or_else(|| Arc::new(|| {}));
        if rune::tooling::headless_run().is_some() {
            match book_images(&doc, wake, true) {
                Ok(images) => self.annotations.notebooks.images = images,
                Err(e) => self.annotations.status = e,
            }
            return;
        }
        let seq = self.annotations.notebooks.images_seq;
        let sender = self.events_tx.clone();
        std::thread::spawn(move || {
            let result = book_images(&doc, wake.clone(), false);
            let _ = sender.send(Event::Annotations(Msg::NotebookImages {
                book_id,
                seq,
                result,
            }));
            wake();
        });
    }
=======
>>>>>>> 39bc2772558d64a6d2daebc73288361ca7b1ff6e
    fn edit_book_note(&mut self) {
        let Some(doc) = self.book().and_then(|b| b.note.as_ref()).cloned() else {
            return;
        };
        let mut fields = BTreeMap::new();
        super::workflow::editable_fields(&doc.value, "", &mut fields);
        self.annotations.notebooks.editing = fields;
    }
    fn save_book_note_edits(&mut self) {
        let Some(mut book) = self.book().cloned() else {
            return;
        };
        let Some(doc) = &mut book.note else {
            return;
        };
        for (path, input) in &self.annotations.notebooks.editing {
            if let Some(v) = doc.value.pointer_mut(path) {
                *v = json!(input.text);
            }
        }
        match notebook::validate(doc) {
            Ok(()) => {
                if self.persist_book(book) {
                    self.annotations.notebooks.editing.clear();
                    self.annotations.status = "Your edits are saved on this PC.".into();
                }
            }
            Err(e) => self.annotations.status = e,
        }
    }
    pub(super) fn share_annotation(&mut self, book: bool) {
        if self.annotations.busy
            || (book && !self.annotations.notebooks.editing.is_empty())
            || (!book && !self.annotations.editing.is_empty())
        {
            self.annotations.status = "Finish writing and save your edits before sharing.".into();
            return;
        }
        if rune::tooling::headless_run().is_some() {
            return;
        }
        let result = if book {
            self.book()
                .filter(|b| b.fresh())
                .and_then(|b| b.note.as_ref())
                .ok_or_else(|| "Write the current notebook note before sharing.".to_string())
                .and_then(|doc| {
                    share::notebook(doc)
                        .map(|html| (doc.value["title"].as_str().unwrap().to_owned(), html))
                })
        } else {
            self.annotations
                .note
                .as_ref()
                .zip(self.annotations.approved.as_ref())
                .ok_or_else(|| "Write and approve a note before sharing.".to_string())
                .and_then(|(note, a)| {
                    share::capture(note, a)
                        .map(|html| (note["title"].as_str().unwrap().to_owned(), html))
                })
        };
        match result {
            Ok((title, html)) => {
                match sidenote::platform::save_html_dialog(&share::default_name(&title)) {
                    Ok(Some(path)) => match share::save(&path, &html) {
                        Ok(()) => self.annotations.notebooks.shared = Some(path),
                        Err(e) => self.annotations.status = e,
                    },
                    Ok(None) => {}
                    Err(e) => self.annotations.status = e.to_string(),
                }
            }
            Err(e) => self.annotations.status = e,
        }
    }
}
fn primary(label: &str, key: &str, p: Palette) -> El {
    crate::ui::widgets::button(label, key, crate::ui::widgets::ButtonRole::Primary, p)
}
fn load_error_banner(error: &str, p: Palette) -> El {
    let retry = crate::ui::widgets::action("Retry", p)
        .key("notebooks-retry")
        .on_press(|s: &mut State| s.load_notebooks());
    error_state("Could not load notebooks", error, Some(retry), p)
}
pub(super) fn list_section(s: &State, p: Palette) -> El {
    let mut items = col().w_full().gap(4.0);
    for b in &s.annotations.notebooks.books {
        let id = b.id.clone();
        let row_key = format!("notebook-row-{}", b.id);
        let opener_key = row_key.clone();
        items = items.child(
            pressable(
                col()
                    .w_full()
                    .gap(4.0)
                    .padding(16.0)
                    .child(roles::TITLE.wrap(&b.title, p.ink).max_lines(2))
                    .child(roles::SMALL.wrap(
                        if b.purpose.is_empty() {
                            format!("{} captures", b.captures.len())
                        } else {
                            format!(
                                "{} captures  {}  {}",
                                b.captures.len(),
                                roles::DOT,
                                b.purpose
                            )
                        },
                        p.soft,
                    )),
            )
            .key(row_key)
            .hover(p.chip)
            .on_press(move |s: &mut State| {
                remember_opener(s, LIST_PLACE.into(), &opener_key);
                s.open_notebook(&id);
            }),
        );
    }
    if let Some(error) = &s.annotations.notebooks.error {
        items = items.child(load_error_banner(error, p));
    } else if s.annotations.notebooks.loaded && s.annotations.notebooks.books.is_empty() {
        items = items.child(
            roles::SMALL
                .wrap(
                    "Group captures into a notebook, then explain the whole story.",
                    p.soft,
                )
                .padding(16.0),
        );
    }
    col()
        .w_full()
        .gap(10.0)
        .mb(16.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(roles::SECTION.wrap("Notebooks", p.ink))
                .child(
                    crate::ui::widgets::action("New notebook", p)
                        .key("new-notebook")
                        .on_press(|s: &mut State| {
                            remember_opener(s, LIST_PLACE.into(), "new-notebook");
                            s.new_notebook();
                        }),
                ),
        )
        .child(hex::settings::card("Your notebooks", items, p))
        .key("notebooks-list")
}
pub(super) fn picker(s: &State, p: Palette) -> El {
    let header = screen_header(
        text("Add to notebook"),
        Some(roles::SMALL.wrap("Choose a notebook for this capture.", p.soft)),
        Vec::new(),
        p,
    );
    let mut choices = col().w_full().gap(16.0);
    if let Some(error) = &s.annotations.notebooks.error {
        choices = choices.child(load_error_banner(error, p));
    }
    for b in &s.annotations.notebooks.books {
        let id = b.id.clone();
        choices = choices.child(
            link(&b.title, p)
                .key(format!("choose-notebook-{}", b.id))
                .on_press(move |s: &mut State| s.add_to_chosen_notebook(&id)),
        );
    }
    choices = choices
        .child(
            primary("New notebook", "picker-new-notebook", p)
                .on_press(|s: &mut State| s.new_notebook()),
        )
        .child(
            crate::ui::widgets::action("Cancel", p)
                .on_press(|s: &mut State| s.annotations.notebooks.picker = None),
        );
    col().w_full().child(header).child(choices)
}
pub(super) fn confirmation(s: &State, p: Palette) -> El {
    let path = s.annotations.notebooks.shared.as_ref().unwrap();
    let copy = path.clone();
    let reveal = path.clone();
    let header = screen_header(
        text("HTML page saved"),
        Some(roles::READ.wrap(
            "One file with your note and approved images. It works offline and is ready to share.",
            p.ink,
        )),
        Vec::new(),
        p,
    );
    col()
        .w_full()
        .gap(18.0)
        .key("share-confirmation")
        .child(col().w_full().child(header).child(roles::SMALL.wrap(
            path.file_name().unwrap_or_default().to_string_lossy(),
            p.soft,
        )))
        .child(
            row()
                .gap(12.0)
                .flex_wrap()
                .child(
                    primary("Copy file", "share-copy-file", p).on_press(move |s: &mut State| {
                        if rune::tooling::headless_run().is_none() {
                            s.annotations.status = match sidenote::platform::copy_file(&copy) {
                                Ok(()) => {
                                    "File copied. Paste it where you want to share it.".into()
                                }
                                Err(e) => format!("Could not copy the file: {e}"),
                            };
                        }
                    }),
                )
                .child(link("Show in folder", p).key("share-show-folder").on_press(
                    move |s: &mut State| {
                        if rune::tooling::headless_run().is_none()
                            && sidenote::platform::reveal_file(&reveal).is_err()
                        {
                            s.annotations.status = "Could not show the file in its folder.".into();
                        }
                    },
                )),
        )
        .child(
            link("Back to note", p)
                .key("share-back")
                .on_press(|s: &mut State| s.annotations.notebooks.shared = None),
        )
}
fn book_images(
    doc: &Document,
    wake: rune::Waker,
    wait: bool,
) -> Result<BTreeMap<String, Image>, String> {
    notebook::validate(doc)?;
    let cache = ImageCache::new(wake);
    let mut images = BTreeMap::new();
    for asset in &doc.assets {
        for frame in &asset.approved.approval.frames {
            if let Ok(bytes) = file_reads::read(
                &asset.approved.folder.join(&frame.marked),
                annotations::IMAGE_MAX_BYTES,
            ) {
                let image = cache.load(bytes);
                if wait {
                    let _ = image.wait();
                }
                images.insert(format!("{}:{}", asset.key, frame.index), image);
            }
        }
    }
    Ok(images)
}

fn breadcrumb(s: &State, p: Palette) -> El {
    super::super::widgets::breadcrumb(
        "Annotations",
        s.book().map_or("Notebook", |b| b.title.as_str()),
        "notebook-breadcrumb",
        p,
        |s| {
            s.cancel_annotation_note();
            s.annotations.notebooks.selected = None;
            s.annotations.notebooks.note_open = false;
        },
    )
}
pub(super) fn page(s: &State, width: f32, p: Palette) -> El {
    let mut page = col()
        .w_full()
        .gap(16.0)
        .key("notebook-page")
        .child(breadcrumb(s, p));
    let Some(book) = s.book() else {
        return page.child(error_state(
            "Notebook unavailable",
            "Return to Annotations and choose another notebook.",
            None,
            p,
        ));
    };
    if s.annotations.notebooks.note_open {
        return note_page(s, book, width, p, page);
    }
    if s.annotations.notebooks.meta {
        let kit = theme::kit(&p);
        return page
            .child(
                col()
                    .w_full()
                    .child(screen_header(text("Notebook details"), None, Vec::new(), p))
                    .child(
                        TextInput::new(&s.annotations.notebooks.title)
                            .label("Notebook title")
                            .placeholder("Notebook title")
                            .on_line_edit(|s: &mut State| &mut s.annotations.notebooks.title)
                            .build(&kit)
                            .key("notebook-title")
                            .w_full(),
                    ),
            )
            .child(
                TextInput::new(&s.annotations.notebooks.purpose)
                    .label("Purpose, optional")
                    .placeholder("Purpose, optional")
                    .on_line_edit(|s: &mut State| &mut s.annotations.notebooks.purpose)
                    .build(&kit)
                    .key("notebook-purpose")
                    .w_full(),
            )
            .child(
                primary("Save notebook", "save-notebook", p)
                    .on_press(|s: &mut State| s.save_notebook_metadata()),
            );
    }
    let mut actions = vec![
        primary("Write notebook note", "write-notebook-note", p)
            .button_disabled(book.captures.is_empty())
            .on_press(|s: &mut State| s.write_notebook_note()),
        crate::ui::widgets::action("Edit details", p)
            .key("edit-notebook")
            .on_press(|s: &mut State| s.edit_notebook_metadata()),
    ];
    if book.note.is_some() {
        actions.push(
            link("Open note", p)
                .key("open-notebook-note")
                .on_press(|s: &mut State| s.annotations.notebooks.note_open = true),
        );
    }
    let meta =
        (!book.purpose.is_empty()).then(|| roles::READ.wrap(&book.purpose, p.soft).max_lines(1));
    let header = col()
        .w_full()
        .child(screen_header(
            text(&book.title).max_lines(2).help(book.title.clone()),
            meta,
            actions,
            p,
        ))
        .child(roles::SMALL.wrap(
            "Uses each capture's note, no images sent. Drag or Alt+Up/Down to reorder.",
            p.soft,
        ));
    page = page.child(header);
    for (i, r) in book.captures.iter().enumerate() {
        let key = r.key.clone();
        let keyboard_key = key.clone();
        let drag_key = key.clone();
        let open_key = format!("notebook-open-{key}");
        let open_book_id = book.id.clone();
        let remove_key = key.clone();
        let folder = r.folder.clone();
        let capture = s.annotations.captures.iter().find(|c| c.folder == r.folder);
        let meta = format!(
            "{} {} {} marks {} {}",
            capture.map_or_else(|| "Date unknown".into(), date),
            roles::DOT,
            capture.map_or(0, |c| c.data.marks.len()),
            roles::DOT,
            if s.annotations.thumbnails.contains_key(&r.folder) {
                "Note ready"
            } else {
                "Needs review"
            }
        );
        let card = pressable(
            row()
                .w_full()
                .gap(10.0)
                .padding(12.0)
                .items_center()
                .child(number(i + 1, p))
                .child(
                    crate::ui::icons::draw(&crate::ui::icons::GRIP_VERTICAL, 18.0, p.soft)
                        .key(format!("notebook-grip-{key}"))
                        .help("Drag to reorder"),
                )
                .child(thumbnail(
                    s,
                    &r.folder,
                    format!("notebook-thumbnail-{key}"),
                    p,
                ))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(5.0)
                        .child(roles::TITLE.wrap(&r.title, p.ink).max_lines(1))
                        .child(roles::META.wrap(meta, p.soft).max_lines(1)),
                )
                .child(
                    crate::ui::widgets::action("Open", p)
                        .key(open_key.clone())
                        .on_press(move |s: &mut State| {
                            remember_opener(
                                s,
                                notebook_place(&open_book_id, "captures"),
                                &open_key,
                            );
                            if let Some(index) = s
                                .annotations
                                .captures
                                .iter()
                                .position(|c| c.folder == folder)
                            {
                                s.annotations.notebooks.selected = None;
                                s.select_annotation(index);
                            }
                        }),
                )
                .child(
                    crate::ui::widgets::action("Remove", p)
                        .key(format!("notebook-remove-{key}"))
                        .on_press(move |s: &mut State| s.remove_book_capture(&remove_key)),
                ),
        )
        .key(format!("notebook-capture-{key}"))
        .h(crate::ui::kit::tokens::row_height(76.0))
        .border(
            1.0,
            if s.annotations.notebooks.dragging.as_deref() == Some(key.as_str()) {
                p.ink
            } else {
                p.line
            },
        )
        .radius(crate::ui::kit::tokens::corner(9.0))
        .fill(p.card)
        .help("Drag to reorder. Alt+Up and Alt+Down also move this capture.")
        .on_key(move |s: &mut State, e: &rune::KeyEvent, _| {
            if e.mods.alt && matches!(e.key, Key::Up | Key::Down) {
                s.move_book_capture_by_key(&keyboard_key, if e.key == Key::Up { -1 } else { 1 });
                true
            } else {
                false
            }
        })
        .on_drag(move |s: &mut State, d: &mut rune::Drag, _| {
            if d.phase == rune::Phase::Up {
                if !d.cancelled() {
                    let distance = ((d.y - d.start_y) / (d.h + 16.0)).round() as isize;
                    s.move_book_capture_by_key(&drag_key, distance);
                }
                s.annotations.notebooks.dragging = None;
            } else if s.book_capture_pos(&drag_key).is_some() {
                s.annotations.notebooks.dragging = Some(drag_key.clone());
            } else {
                s.annotations.notebooks.dragging = None;
            }
        });
        page = page.child(card);
    }
    page = page.child(
        crate::ui::widgets::action("Add captures", p)
            .key("notebook-add-captures")
            .on_press(|s: &mut State| s.annotations.notebooks.add = !s.annotations.notebooks.add),
    );
    if s.annotations.notebooks.add || book.captures.is_empty() {
        for c in &s.annotations.captures {
            if !book.captures.iter().any(|r| r.folder == c.folder) {
                let add_key = media::capture_key(c);
                let button_key = format!("notebook-add-{add_key}");
                page = page.child(
                    crate::ui::widgets::action(format!("Add {}", c.title()), p)
                        .key(button_key)
                        .on_press(move |s: &mut State| s.add_book_capture(&add_key)),
                );
            }
        }
    }
    if book.note.is_some() && !book.fresh() {
        page = page.child(roles::SMALL.wrap(
            "Notebook changed. Write the note again before sharing.",
            p.warn,
        ));
    }
    page
}
fn field_label(path: &str, value: &Value) -> String {
    let parts = path.split('/').collect::<Vec<_>>();
    let number = |i: usize| {
        parts
            .get(i)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0)
            + 1
    };
    match parts.get(1).copied().unwrap_or("") {
        "title" => "Title".into(),
        "summary" => "Summary".into(),
        "open_questions" => format!("Open question {}", number(2)),
        "todos" => format!(
            "To-do {} {}",
            number(2),
            parts.last().unwrap_or(&"text").replace('_', " ")
        ),
        "sections" => match parts.get(3).copied().unwrap_or("") {
            "heading" => format!("Capture {} heading", number(2)),
            "paragraphs" => format!("Capture {} explanation {}", number(2), number(4)),
            "figures" => {
                if parts.get(5) == Some(&"caption") {
                    format!("Capture {} frame {} caption", number(2), number(4))
                } else {
                    format!(
                        "Capture {} frame {} mark {} {}",
                        number(2),
                        number(4),
                        value
                            .pointer(path.rsplit_once('/').map_or("", |(parent, _)| parent))
                            .and_then(|c| c["mark_number"].as_u64())
                            .unwrap_or(number(6) as u64),
                        parts.last().unwrap_or(&"text")
                    )
                }
            }
            _ => "Note text".into(),
        },
        _ => "Note text".into(),
    }
}

fn note_page(s: &State, book: &Notebook, width: f32, p: Palette, mut page: El) -> El {
    let mut actions = row().gap(12.0).items_center().flex_wrap().child(
        link("Back to notebook", p)
            .key("back-to-notebook")
            .on_press(|s: &mut State| {
                s.cancel_annotation_note();
                s.annotations.notebooks.note_open = false;
            }),
    );
    if s.annotations.busy {
        actions = actions.child(
            crate::ui::widgets::action("Cancel", p)
                .key("notebook-cancel")
                .on_press(|s: &mut State| s.cancel_annotation_note()),
        );
    } else if book.note.is_some() {
        let editing = !s.annotations.notebooks.editing.is_empty();
        actions = actions.child(
            crate::ui::widgets::action(if editing { "Save changes" } else { "Edit note" }, p)
                .key("edit-notebook-note")
                .on_press(move |s: &mut State| {
                    if editing {
                        s.save_book_note_edits()
                    } else {
                        s.edit_book_note()
                    }
                }),
        );
        if !editing {
            actions = actions.child(
                primary("Share", "share-notebook", p)
                    .button_disabled(!book.fresh())
                    .on_press(|s: &mut State| s.share_annotation(true)),
            );
        }
    }
    page = page.child(actions);
    if s.annotations.busy {
        return page
            .child(roles::SECTION.wrap("Draft", p.ink).key("notebook-draft"))
            .child(
                roles::READ
                    .wrap(
                        generation::notebook_stream_preview(&s.annotations.stream),
                        p.ink,
                    )
                    .key("notebook-stream"),
            );
    }
    let Some(doc) = &book.note else {
        return page.child(empty_state(
            "No notebook note yet",
            "Write the notebook note when the captures are ready.",
            None,
            p,
        ));
    };
    let Some(validation) = &s.annotations.pictures.book_validation else {
        return page.child(roles::SMALL.wrap("Loading approved frames...", p.soft));
    };
    if let Err(e) = validation {
        return page.child(error_state("This notebook note needs review", e, None, p));
    }
    let reading = notebook::reading_value(doc);
    if !s.annotations.notebooks.editing.is_empty() {
        let kit = theme::kit(&p);
        let mut fields = s.annotations.notebooks.editing.iter().collect::<Vec<_>>();
        fields.sort_by_key(|(k, _)| {
            if k.as_str() == "/title" {
                0
            } else if k.as_str() == "/summary" {
                1
            } else {
                2
            }
        });
        for (path, input) in fields {
            let key = path.clone();
            page = page
                .child(roles::GROUP.wrap(field_label(path, &reading), p.soft))
                .child(
                    TextArea::new(input)
                        .rows(3)
                        .width(None)
                        .label(field_label(path, &reading))
                        .on_edit(move |s: &mut State| {
                            s.annotations.notebooks.editing.get_mut(&key).unwrap()
                        })
                        .build(&kit)
                        .key(format!("notebook-edit-{path}"))
                        .w_full(),
                );
        }
        return page;
    }
    if !book.fresh() {
        page = page.child(roles::SMALL.wrap(
            "Notebook changed. Write the note again before sharing.",
            p.warn,
        ));
    }
    let value = &reading;
    let title = value["title"].as_str().unwrap();
    page = page.child(
        col()
            .w_full()
            .child(screen_header(
                text(title)
                    .max_lines(2)
                    .help(title)
                    .key("notebook-note-title"),
                None,
                Vec::new(),
                p,
            ))
            .child(
                roles::READ
                    .wrap(value["summary"].as_str().unwrap(), p.ink)
                    .key("notebook-note-summary")
                    .selectable(true),
            ),
    );
    for (i, section) in value["sections"].as_array().unwrap().iter().enumerate() {
        page = page.child(
            roles::SECTION
                .wrap(section["heading"].as_str().unwrap(), p.ink)
                .mt(16.0)
                .key(format!("notebook-section-{i}")),
        );
        for paragraph in section["paragraphs"].as_array().unwrap() {
            page = page.child(
                roles::READ
                    .wrap(paragraph.as_str().unwrap(), p.ink)
                    .selectable(true),
            );
        }
        for (fi, figure) in section["figures"].as_array().unwrap().iter().enumerate() {
            if let Some(reference) = figure["same_screen"].as_str() {
                page = page.child(
                    roles::SMALL
                        .wrap(reference, p.soft)
                        .key(format!("notebook-reuse-{i}-{fi}")),
                );
                for explanation in figure["reuse_explanations"].as_array().unwrap() {
                    page = page.child(
                        roles::READ
                            .wrap(explanation.as_str().unwrap(), p.ink)
                            .selectable(true),
                    );
                }
                continue;
            }
            let frame = figure["keyframe_index"].as_u64().unwrap();
            let image_key = format!("{}:{frame}", section["capture_key"].as_str().unwrap());
            let side = width >= 860.0;
            let iw = if side { width - 320.0 } else { width };
            let mut image = el()
                .w(iw)
                .h(iw * 0.5625)
                .role("img")
                .label("Approved redacted frame with numbered marks")
                .key(format!("notebook-image-{i}-{frame}"));
            if let Some(img) = s.annotations.notebooks.images.get(&image_key)
                && let Some([w, h]) = img.size()
            {
                image = image.h(iw * h as f32 / w as f32).pixels(img.pixels());
                for c in figure["callouts"].as_array().unwrap() {
                    let n = c["mark_number"].as_u64().unwrap();
                    let old = c["original_mark_number"].as_u64().unwrap_or(n);
                    if old != n
                        && let Some(b) = c["boxNorm"].as_array()
                    {
                        let scale = iw / w as f32;
                        let bw = ((old.to_string().len().max(n.to_string().len()) as f32 * 12.0
                            + 6.0)
                            .max(22.0))
                            * scale;
                        let bh = 22.0 * scale;
                        let x = (b[0].as_f64().unwrap() as f32 * w as f32).floor() * scale;
                        let y = (b[1].as_f64().unwrap() as f32 * h as f32).floor() * scale;
                        image = image.child(
                            el().absolute(
                                x.min((iw - bw).max(0.0)),
                                y.min((iw * h as f32 / w as f32 - bh).max(0.0)),
                            )
                            .w(bw)
                            .h(bh)
                            .fill(rune::Color {
                                r: rune::color::srgb_decode(30.0 / 255.0),
                                g: rune::color::srgb_decode(74.0 / 255.0),
                                b: rune::color::srgb_decode(116.0 / 255.0),
                                a: 1.0,
                            })
                            .items_center()
                            .justify_center()
                            .child(
                                roles::META
                                    .wrap(
                                        n.to_string(),
                                        rune::Color {
                                            r: 1.0,
                                            g: 1.0,
                                            b: 1.0,
                                            a: 1.0,
                                        },
                                    )
                                    .font(theme::display(16.0 * scale)),
                            ),
                        );
                    }
                }
            }
            let mut callouts = col().w(if side { 300.0 } else { width }).gap(10.0);
            for c in figure["callouts"].as_array().unwrap() {
                let n = c["mark_number"].as_u64().unwrap() as usize;
                callouts = callouts.child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .padding(12.0)
                        .border(1.0, p.line)
                        .radius(crate::ui::kit::tokens::corner(8.0))
                        .fill(p.card)
                        .key(format!("notebook-callout-{i}-{n}"))
                        .child(
                            row()
                                .gap(8.0)
                                .items_center()
                                .child(number(n, p))
                                .child(roles::NAME.wrap(c["label"].as_str().unwrap(), p.ink)),
                        )
                        .child(
                            roles::SMALL
                                .wrap(c["explanation"].as_str().unwrap(), p.ink)
                                .selectable(true),
                        ),
                );
            }
            page = page
                .child(if side {
                    row().w_full().gap(20.0).child(image).child(callouts)
                } else {
                    col().w_full().gap(12.0).child(image).child(callouts)
                })
                .child(roles::META.wrap(figure["caption"].as_str().unwrap(), p.soft));
        }
    }
    page = page.child(roles::SECTION.wrap("Open questions", p.ink).mt(16.0));
    for q in value["open_questions"].as_array().unwrap() {
        page = page.child(
            roles::READ
                .wrap(q.as_str().unwrap(), p.ink)
                .selectable(true),
        );
    }
    page = page.child(roles::SECTION.wrap("To-dos", p.ink).mt(16.0));
    for t in value["todos"].as_array().unwrap() {
        page = page.child(
            roles::READ
                .wrap(t["action"].as_str().unwrap(), p.ink)
                .selectable(true),
        );
    }
    page
}
fn scene_notebook(root: &std::path::Path) -> anyhow::Result<(Notebook, Vec<Input>, Vec<Capture>)> {
    use std::fs;
    let directory = tempfile::tempdir_in(root)?;
    let mut book = Notebook::new("Paper prototypes and Friday review");
    book.purpose = "Explain the workshop setup and the next review.".into();
    let mut inputs = Vec::new();
    let mut captures = Vec::new();
    for (index, title) in [
        "Workshop setup",
        "Materials for the prototype",
        "Friday review",
    ]
    .iter()
    .enumerate()
    {
        let number = index + 1;
        let folder = directory.path().join(format!("capture-{number}.scrawl"));
        fs::create_dir(&folder)?;
        fs::create_dir(folder.join("frames"))?;
        let mut manifest: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/annotations/synthetic.scrawl/scrawl.json"
        ))?;
        manifest["id"] = json!(format!("notebook-synthetic-{number}"));
        manifest["target"]["windowTitle"] = json!(title);
        fs::write(folder.join("scrawl.json"), serde_json::to_vec(&manifest)?)?;
        fs::write(
            folder.join("frames/frame-01.png"),
            include_bytes!(
                "../../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-01.png"
            ),
        )?;
        fs::write(
            folder.join("frames/frame-02.png"),
            include_bytes!(
                "../../../tests/fixtures/annotations/synthetic.scrawl/frames/frame-02.png"
            ),
        )?;
        let capture = annotations::read_capture(&folder)?;
        let review = capture
            .data
            .keyframes
            .iter()
            .enumerate()
            .map(|(i, frame)| ReviewFrame {
                index: frame.index,
                included: true,
                masks: if i == 0 {
                    vec![media::SYNTHETIC_MASK]
                } else {
                    Vec::new()
                },
            })
            .collect::<Vec<_>>();
        let approved = media::approve(&capture, &review, root)?;
        let value = note::synthetic_note(&approved);
        note::validate(&value, &approved).map_err(anyhow::Error::msg)?;
        note::save(&approved.folder, &value)?;
        media::publish_latest(root, &approved)?;
        book.add(&capture);
        inputs.push(Input {
            key: media::capture_key(&capture),
            approved,
            note: value,
        });
        captures.push(capture);
    }
    let _ = directory.keep();
    Ok((book, inputs, captures))
}

pub(in crate::ui) fn scene(s: &mut State, name: &str) {
    super::scene(s, "annotations-list");
    let (mut book, inputs, captures) = scene_notebook(&s.store.root).expect("synthetic notebooks");
    let mut doc = notebook::synthetic_document(&book, &inputs).unwrap();
    if let Ok(bytes) = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools/ui-fixtures/notebook-note.json"),
    ) && let Ok(mut value) = serde_json::from_slice::<Value>(&bytes)
    {
        if let Some(sections) = value["sections"].as_array_mut() {
            for (section, reference) in sections.iter_mut().zip(&book.captures) {
                section["capture_key"] = json!(reference.key);
            }
        }
        let actual = Document {
            value,
            assets: doc.assets.clone(),
        };
        if notebook::validate(&actual).is_ok() {
            doc = actual;
        }
    }
    book.note = Some(doc.clone());
    book.note_revision = book.revision;
    notebook::save(&s.store.root, &book).unwrap();
    s.annotations.captures = captures;
    s.annotations.thumbnails = thumbnails(
        &s.store.root,
        &s.annotations.captures,
        s.waker.clone().unwrap_or_else(|| Arc::new(|| {})),
        true,
    );
    s.annotations.notebooks.books = vec![book.clone()];
    s.annotations.status.clear();
    if name == "notebook-needs-review" {
        let original = inputs[0].approved.folder.join("note.json");
        assert!(original.starts_with(&s.store.root));
        std::fs::rename(&original, original.with_file_name("note.saved.json")).unwrap();
        s.annotations.notebooks.books[0].note = None;
    }
    if name != "notebooks" {
        s.open_notebook(&book.id);
        s.annotations.notebooks.note_open = name == "notebook-note" || name == "share-confirmation";
    }
    if name == "share-confirmation" {
        let path = s
            .store
            .root
            .join(share::default_name(doc.value["title"].as_str().unwrap()));
        share::save(&path, &share::notebook(&doc).unwrap()).unwrap();
        s.annotations.notebooks.shared = Some(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scene_reopens_fresh_bundles() {
        let root = tempfile::tempdir().unwrap();
        let (book, inputs, captures) = scene_notebook(root.path()).unwrap();
        assert_eq!(captures.len(), 3);
        for capture in captures {
            let reopened = annotations::read_capture(&capture.folder).unwrap();
            assert_eq!(reopened.data.id, capture.data.id);
            assert!(
                notebook::load_capture_note(root.path(), &reopened)
                    .unwrap()
                    .is_some()
            );
        }
        notebook::synthetic_document(&book, &inputs).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn scene_bundle_link_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let (_, _, captures) = scene_notebook(root.path()).unwrap();
        let link = root.path().join("linked.scrawl");
        let target = &captures[0].folder;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(made.success(), "could not create the test junction");
        }
        let error = annotations::read_capture(&link).expect_err("linked bundle accepted");
        assert_eq!(error.to_string(), "Bundle is not a regular folder");
    }

    #[test]
    fn editor_uses_the_image_badge_number_across_frames() {
        let value = json!({"sections":[{"figures":[{}, {"callouts":[{"mark_number":3}]}]}]});
        assert_eq!(
            field_label("/sections/0/figures/1/callouts/0/explanation", &value),
            "Capture 1 frame 2 mark 3 explanation"
        );
    }

    #[test]
    fn notebook_read_error_survives_scan_keeps_cache_and_retries() {
        use rune::{Env, Runtime, text::TextSystem};

        const EMPTY_HELPER: &str = "Group captures into a notebook, then explain the whole story.";
        const ERROR_TITLE: &str = "Could not load notebooks";

        let root = tempfile::tempdir().unwrap();
        let notebooks_dir = root.path().join("annotations/notebooks");
        std::fs::create_dir_all(&notebooks_dir).unwrap();
        let bad_file = notebooks_dir.join("bad.json");
        std::fs::write(&bad_file, "{not valid json").unwrap();

        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.annotations.open = true;
        s.load_notebooks();

        let mut rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                list_section(s, p)
            },
            (720.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);

        let has_text = |rt: &Runtime<State>, needle: &str| {
            rt.elements()
                .iter()
                .any(|el| !el.exiting && el.text.as_deref() == Some(needle))
        };
        let click = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).expect("retry button should exist");
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
        };

        assert!(has_text(&rt, ERROR_TITLE));
        assert!(!has_text(&rt, EMPTY_HELPER));
        assert!(rt.find("notebooks-retry").is_some());

        rt.update(|s, _| {
            s.apply_annotations(Msg::Scanned {
                scan: Scan::default(),
                roots: None,
                shortcut: None,
                disabled: false,
                can_record: true,
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(has_text(&rt, ERROR_TITLE));
        assert!(rt.find("notebooks-retry").is_some());

        click(&mut rt, "notebooks-retry");
        assert!(has_text(&rt, ERROR_TITLE));
        assert!(!has_text(&rt, EMPTY_HELPER));

        std::fs::remove_file(&bad_file).unwrap();
        click(&mut rt, "notebooks-retry");
        assert!(!has_text(&rt, ERROR_TITLE));
        assert!(has_text(&rt, EMPTY_HELPER));

        let book = Notebook::new("Cached notebook");
        notebook::save(root.path(), &book).unwrap();
        rt.update(|s, _| s.load_notebooks());
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.notebooks.books.len(), 1);
        assert!(!has_text(&rt, ERROR_TITLE));

        std::fs::write(&bad_file, "{still broken").unwrap();
        rt.update(|s, _| {
            s.load_notebooks();
            s.apply_annotations(Msg::Scanned {
                scan: Scan::default(),
                roots: None,
                shortcut: None,
                disabled: false,
                can_record: true,
            });
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.notebooks.books.len(), 1);
        assert!(has_text(&rt, ERROR_TITLE));
        assert!(rt.find(&format!("notebook-row-{}", book.id)).is_some());

        let mut newer = book.clone();
        newer.title = "Newer title".into();
        notebook::save(root.path(), &newer).unwrap();
        rt.update(|s, _| {
            s.config.features.annotations = true;
            s.open_notebook(&book.id);
            assert!(s.book().is_none());
            s.annotations.notebooks.title = TextEdit::new("Older title");
            s.save_notebook_metadata();
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/annotations/synthetic.scrawl");
            s.annotations.notebooks.picker = Some(annotations::read_capture(&fixture).unwrap());
            s.add_to_chosen_notebook(&book.id);
            s.annotations.notebooks.picker = None;
            s.annotations.notebooks.selected = None;
            assert!(s.annotations.status.contains("nothing was changed"));
        });
        rt.settle_all();
        rt.frame(0.0);
        std::fs::remove_file(&bad_file).unwrap();
        let stored = notebook::list(root.path()).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].title, "Newer title");
        assert!(stored[0].captures.is_empty());
        std::fs::write(&bad_file, "{still broken").unwrap();

        std::fs::remove_file(&bad_file).unwrap();
        click(&mut rt, "notebooks-retry");
        assert_eq!(rt.state.annotations.notebooks.books.len(), 1);
        assert!(!has_text(&rt, ERROR_TITLE));
    }

    #[test]
    fn picker_shows_notebook_load_error_and_retries_in_place() {
        use rune::{Env, Runtime, text::TextSystem};

        const ERROR_TITLE: &str = "Could not load notebooks";

        let root = tempfile::tempdir().unwrap();
        let book = Notebook::new("Existing notebook");
        notebook::save(root.path(), &book).unwrap();
        let bad_file = root.path().join("annotations/notebooks/bad.json");
        std::fs::write(&bad_file, "{not valid json").unwrap();

        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        s.annotations.captures =
            annotations::scan(&fixtures.join("tests/fixtures/annotations")).captures;
        let folder = s.annotations.captures[0].folder.clone();
        s.annotations.open = true;
        s.annotations.selected = Some(folder);
        s.choose_notebook_for_capture();
        assert!(s.annotations.notebooks.picker.is_some());

        let mut rt = Runtime::with_text(
            s,
            super::super::super::view,
            (1320.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        rt.settle_all();
        rt.frame(0.0);

        let has_text = |rt: &Runtime<State>, needle: &str| {
            rt.elements()
                .iter()
                .any(|el| !el.exiting && el.text.as_deref() == Some(needle))
        };

        assert!(rt.state.annotations.notebooks.picker.is_some());
        assert!(has_text(&rt, "Add to notebook"));
        assert!(has_text(&rt, ERROR_TITLE));
        assert!(rt.find("notebooks-retry").is_some());
        assert!(rt.find("picker-new-notebook").is_some());

        std::fs::remove_file(&bad_file).unwrap();
        let (x, y) = rt
            .find("notebooks-retry")
            .expect("retry button should exist");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);

        assert!(rt.state.annotations.notebooks.picker.is_some());
        assert!(!has_text(&rt, ERROR_TITLE));
        assert!(rt.find(&format!("choose-notebook-{}", book.id)).is_some());
    }

    fn book_ref(key: &str) -> notebook::Reference {
        notebook::Reference {
            key: key.to_owned(),
            folder: PathBuf::from(format!("/synthetic/{key}.hexannotation")),
            title: key.to_owned(),
        }
    }

    fn keys(s: &State) -> Vec<String> {
        s.book()
            .unwrap()
            .captures
            .iter()
            .map(|r| r.key.clone())
            .collect()
    }

    fn page_runtime(keys_init: &[&str]) -> (tempfile::TempDir, rune::Runtime<State>) {
        use rune::{Env, Runtime, text::TextSystem};
        let root = tempfile::tempdir().unwrap();
        let store = sidenote::core::StateStore::new(root.path().to_path_buf());
        let mut s = State::new_in(Some(store), false);
        s.config.features.annotations = true;
        let mut book = Notebook::new("Sample");
        book.captures = keys_init.iter().map(|k| book_ref(k)).collect();
        notebook::save(&s.store.root, &book).unwrap();
        s.annotations.notebooks.selected = Some(book.id.clone());
        s.annotations.notebooks.books = vec![book];
        let rt = Runtime::with_text(
            s,
            |s, _| {
                let p = theme::palette(false);
                page(s, 720.0, p)
            },
            (800.0, 900.0),
            Env::default(),
            TextSystem::new(theme::fonts(), (theme::SANS, "Inter Variable")),
        );
        (root, rt)
    }

    #[test]
    fn dragging_a_card_follows_its_key_after_insert_remove_or_cancel() {
        let (_root, mut rt) = page_runtime(&["a", "b", "c"]);
        rt.settle_all();
        rt.frame(0.0);

        let [bx, by, bw, bh] = rt.presented("notebook-capture-b").unwrap().0;
        let cx = bx + bw / 2.0;
        let cy = by + bh / 2.0;
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_move(cx, cy + bh + 16.0);
        rt.frame(0.0);
        assert_eq!(
            rt.state.annotations.notebooks.dragging.as_deref(),
            Some("b")
        );

        rt.update(|s, _| {
            let mut shifted = s.book().unwrap().clone();
            shifted.captures.insert(0, book_ref("z"));
            assert!(s.persist_book(shifted));
        });
        rt.pointer_up(cx, cy + bh + 16.0);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(keys(&rt.state), vec!["z", "a", "c", "b"]);
        assert_eq!(rt.state.annotations.notebooks.dragging, None);

        let [bx, by, bw, bh] = rt.presented("notebook-capture-b").unwrap().0;
        let cx = bx + bw / 2.0;
        let cy = by + bh / 2.0;
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_move(cx, cy - (bh + 16.0));
        rt.frame(0.0);
        assert_eq!(
            rt.state.annotations.notebooks.dragging.as_deref(),
            Some("b")
        );
        rt.update(|s, _| {
            let mut without_b = s.book().unwrap().clone();
            without_b.captures.retain(|r| r.key != "b");
            assert!(s.persist_book(without_b));
        });
        rt.pointer_up(cx, cy - (bh + 16.0));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(keys(&rt.state), vec!["z", "a", "c"]);
        assert_eq!(rt.state.annotations.notebooks.dragging, None);
        rt.update(|s, _| {
            let mut restored = s.book().unwrap().clone();
            restored.captures.push(book_ref("b"));
            assert!(s.persist_book(restored));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.annotations.notebooks.dragging, None);

        let [bx, by, bw, bh] = rt.presented("notebook-capture-b").unwrap().0;
        let cx = bx + bw / 2.0;
        let cy = by + bh / 2.0;
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_move(cx, cy - (bh + 16.0));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.pointer_up(cx, cy - (bh + 16.0));
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(keys(&rt.state), vec!["z", "a", "c", "b"]);
        assert_eq!(rt.state.annotations.notebooks.dragging, None);
    }

    #[test]
    fn remove_button_removes_matching_key_after_list_shifts() {
        let (_root, mut rt) = page_runtime(&["a", "b", "c"]);
        rt.settle_all();
        rt.frame(0.0);

        let (rx, ry) = rt.find("notebook-remove-c").unwrap();
        rt.update(|s, _| {
            let mut shifted = s.book().unwrap().clone();
            shifted.captures.insert(0, book_ref("y"));
            assert!(s.persist_book(shifted));
        });
        rt.pointer_move(rx, ry);
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(keys(&rt.state), vec!["y", "a", "b"]);
    }
}
