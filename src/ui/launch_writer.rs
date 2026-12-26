use sidenote::core::launch_snapshot::{Snapshot, default_path};
use std::{io, sync::mpsc, thread};

#[derive(Default)]
pub(super) struct Writer {
    worker: Option<(mpsc::Sender<Snapshot>, thread::JoinHandle<()>)>,
}

impl Writer {
    pub(super) fn submit(&mut self, snapshot: Snapshot) {
        if self.worker.is_none() {
            let path = default_path();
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
                for mut next in rx {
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
    fn close_drains_only_changed_snapshots_in_order() {
        let (tx, rx) = mpsc::channel();
        let mut writer = Writer::default();
        let mut snapshot = Snapshot::empty();
        snapshot.generation = 7;
        let saved = snapshot.clone();
        writer.start(move || {
            (Some(saved), move |next: &Snapshot| {
                tx.send((next.generation, next.theme_mode.clone())).unwrap();
                Ok(())
            })
        });
        writer.submit(snapshot.clone());
        snapshot.theme_mode = "dark".into();
        writer.submit(snapshot.clone());
        writer.submit(snapshot.clone());
        snapshot.theme_mode = "system".into();
        writer.submit(snapshot);
        writer.finish();
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [(8, "dark".into()), (9, "system".into())]
        );
    }
}
