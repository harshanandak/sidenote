use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

type Frames = BTreeMap<u64, Image>;
type Preview = (PathBuf, Result<(ApprovedCapture, Frames), String>);
type Book = (String, Result<BTreeMap<String, Image>, String>);

pub(super) struct Read<T> {
    _live: Arc<()>,
    reply: Receiver<T>,
}

fn take<T>(slot: &mut Option<Read<T>>) -> Option<Result<T, String>> {
    let result = match slot.as_ref()?.reply.try_recv() {
        Ok(result) => Ok(result),
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => Err("Could not load the pictures.".into()),
    };
    *slot = None;
    Some(result)
}

#[derive(Default)]
pub(super) struct Pictures {
    gate: Arc<std::sync::Mutex<()>>,
    pub preview: Option<Read<Preview>>,
    pub note: Option<Read<(PathBuf, Frames)>>,
    pub book: Option<Read<Book>>,
    pub book_validation: Option<Result<(), String>>,
}

impl State {
    fn read_pictures<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ImageCache) -> T + Send + 'static,
    ) -> Read<T> {
        let (tx, reply) = channel();
        let live = Arc::new(());
        let current = Arc::downgrade(&live);
        let gate = self.annotations.pictures.gate.clone();
        let guard = CompletionGuard::new(self, Event::Annotations, Msg::PicturesReady);
        let run = move || {
            let _notify = guard;
            let sender = tx;
            let _lock = gate.lock().unwrap_or_else(|e| e.into_inner());
            if current.upgrade().is_some() {
                let _ = sender.send(work(&ImageCache::new(Arc::new(|| {}))));
            }
        };
        if rune::tooling::headless_run().is_some() {
            run();
        } else {
            let _ = std::thread::Builder::new().spawn(run);
        }
        Read { _live: live, reply }
    }

    pub(super) fn apply_pictures(&mut self) {
        let a = &mut self.annotations;
        if let Some(result) = take(&mut a.pictures.preview)
            && let Some(review) = &a.review
        {
            match result {
                Ok((folder, result)) if Some(&folder) == a.selected.as_ref() => match result {
                    Ok((preview, images)) if &preview.approval.review == review => {
                        a.preview = Some(preview);
                        a.preview_images = images;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        a.preview_images.clear();
                        a.status = e;
                    }
                },
                Err(e) => {
                    a.preview_images.clear();
                    a.status = e;
                }
                _ => {}
            }
        }
        if let Some(Ok((folder, images))) = take(&mut a.pictures.note)
            && a.approved.as_ref().is_some_and(|v| v.folder == folder)
        {
            a.note_images = images;
        }
        if let Some(result) = take(&mut a.pictures.book) {
            let result = match result {
                Ok((id, result)) if Some(&id) == a.notebooks.selected.as_ref() => result,
                Ok(_) => return,
                Err(e) => Err(e),
            };
            a.pictures.book_validation = Some(result.map(|images| a.notebooks.images = images));
        }
    }

    fn finish_scene_pictures(&mut self) {
        if rune::tooling::headless_run().is_some() {
            self.apply_pictures();
        }
    }

    pub(super) fn prepare_annotation_preview(&mut self) {
        self.annotations.pictures.preview = None;
        self.annotations.preview = None;
        let Some(review) = self.annotations.review.clone() else {
            self.annotations.preview_images.clear();
            return;
        };
        if !review.iter().any(|f| f.included) {
            self.annotations.preview_images.clear();
            return;
        }
        let Some(c) = self
            .annotations
            .captures
            .iter()
            .find(|c| Some(&c.folder) == self.annotations.selected.as_ref())
            .cloned()
        else {
            return;
        };
        let root = self.store.root.clone();
        self.annotations.pictures.preview = Some(self.read_pictures(move |cache| {
            let result = (|| {
                let preview = media::prepare(&c, &review, &root)?;
                let mut images = Frames::new();
                for frame in &preview.approval.frames {
                    let bytes = file_reads::read(
                        &preview.folder.join(&frame.marked),
                        annotations::IMAGE_MAX_BYTES,
                    )?;
                    if blake3::hash(&bytes).to_hex().as_str()
                        != preview.approval.file_hashes[&frame.marked]
                    {
                        return Err(std::io::Error::other("Review image changed."));
                    }
                    let image = cache.load(bytes);
                    image
                        .wait()
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    images.insert(frame.index, image);
                }
                preview.verify_preview()?;
                Ok((preview, images))
            })();
            (c.folder, result.map_err(|e| e.to_string()))
        }));
        self.finish_scene_pictures();
    }

    pub(super) fn load_annotation_note_images(&mut self) {
        self.annotations.pictures.note = None;
        self.annotations.note_images.clear();
        let Some(a) = self.annotations.approved.clone() else {
            return;
        };
        self.annotations.pictures.note = Some(self.read_pictures(move |cache| {
            let mut images = Frames::new();
            read_frames(cache, &a, |index, image| {
                images.insert(index, image);
            });
            (a.folder, images)
        }));
        self.finish_scene_pictures();
    }

    pub(super) fn load_book_images(&mut self) {
        self.annotations.pictures.book = None;
        self.annotations.pictures.book_validation = None;
        self.annotations.notebooks.images.clear();
        let Some(book) = self.book() else { return };
        let Some(doc) = book.note.clone() else { return };
        let id = book.id.clone();
        self.annotations.pictures.book = Some(self.read_pictures(move |cache| {
            let result = annotations::notebook::validate(&doc).map(|()| {
                let mut images = BTreeMap::new();
                for asset in &doc.assets {
                    read_frames(cache, &asset.approved, |index, image| {
                        images.insert(format!("{}:{index}", asset.key), image);
                    });
                }
                images
            });
            (id, result)
        }));
        self.finish_scene_pictures();
    }
}

fn read_frames(cache: &ImageCache, a: &ApprovedCapture, mut put: impl FnMut(u64, Image)) {
    for frame in &a.approval.frames {
        if let Ok(bytes) =
            file_reads::read(&a.folder.join(&frame.marked), annotations::IMAGE_MAX_BYTES)
        {
            let image = cache.load(bytes);
            if image.wait().is_ok() {
                put(frame.index, image);
            }
        }
    }
}
