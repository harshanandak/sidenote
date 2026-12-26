use sidenote::core::launch_snapshot::{Snapshot, path_in};
use std::{io, sync::mpsc, thread};

#[derive(Default)]
pub(super) struct Writer {
    worker: Option<(mpsc::Sender<Snapshot>, thread::JoinHandle<()>)>,
}

impl Writer {
    pub(super) fn submit(&mut self, snapshot: Snapshot, root: &std::path::Path) {
        if self.worker.is_none() {
            let path = path_in(root);
            self.start(move || {
                let saved = Snapshot::load_from(&path);
                (saved, move |next: &Snapshot| next.write_to(&path))
            });
        }
        if let Some((tx, _)) = &self.worker {
            let _ = tx.send(snapshot);
        }
    }

    fn start<F>(&mut self, init: impl FnOnce() -> (Option<Snapshot>, F) + Send + 'static)
    where
        F: FnMut(&Snapshot) -> io::Result<()>,
    {
        let (tx, rx) = mpsc::channel::<Snapshot>();
        if let Ok(handle) = thread::Builder::new()
            .name("launch-snapshot".into())
            .spawn(move || {
                let (mut saved, mut write) = init();
                while let Ok(mut next) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        next = newer;
                    }
                    let floor = next.generation;
                    if let Some(last) = &saved {
                        next.generation = last.generation;
                        if &next == last {
                            continue;
                        }
                    }
                    let Some(generation) = floor.max(next.generation).checked_add(1) else {
                        continue;
                    };
                    next.generation = generation;
                    if write(&next).is_ok() {
                        saved = Some(next);
                    }
                }
            })
        {
            self.worker = Some((tx, handle));
        }
    }

    pub(super) fn finish(&mut self) {
        if let Some((tx, handle)) = self.worker.take() {
            drop(tx);
            let _ = handle.join();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_submission_uses_the_open_store_without_rediscovering_it() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Writer::default();
        let mut snapshot = Snapshot::empty();
        (snapshot.window_width, snapshot.window_height) = (1320.0, 800.0);
        writer.submit(snapshot, root.path());
        writer.finish();
        let saved = Snapshot::load_from(&path_in(root.path())).unwrap();
        assert_eq!(saved.window_size(), Some((1320.0, 800.0)));
    }

    #[test]
    fn close_writes_only_the_newest_waiting_snapshot() {
        let (gate, wait) = mpsc::channel::<()>();
        let (tx, rx) = mpsc::channel();
        let mut writer = Writer::default();
        let mut snapshot = Snapshot::empty();
        snapshot.generation = 7;
        snapshot.theme_mode = "dark".into();
        let saved = snapshot.clone();
        writer.start(move || {
            wait.recv().unwrap();
            (Some(saved), move |next: &Snapshot| {
                tx.send((next.generation, next.theme_mode.clone())).unwrap();
                Ok(())
            })
        });
        for mode in ["dark", "light", "system"] {
            snapshot.theme_mode = mode.into();
            writer.submit(snapshot.clone(), std::path::Path::new("."));
        }
        gate.send(()).unwrap();
        writer.finish();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [(8, "system".into())]);
    }

    #[test]
    fn an_unchanged_snapshot_is_not_written() {
        let (tx, rx) = mpsc::channel();
        let mut writer = Writer::default();
        let snapshot = Snapshot::empty();
        let saved = snapshot.clone();
        writer.start(move || {
            (Some(saved), move |next: &Snapshot| {
                tx.send(next.generation).unwrap();
                Ok(())
            })
        });
        writer.submit(snapshot, std::path::Path::new("."));
        writer.finish();
        assert_eq!(rx.try_iter().count(), 0);
    }
}
