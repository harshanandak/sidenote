use super::{FIRST, Fixture, SECOND, idle};
use crate::core::{
    Config,
    meeting_delete::{DeleteError, DeleteStage, Eligibility, busy, suppressed_ids},
    meeting_parts::{self, Phase},
    meeting_router::jobs,
    notes::{Helper, NotesSettings, queue},
    store_io,
};
use serde_json::Value;
use std::{cell::RefCell, fs, io, process::Command, sync::mpsc, thread, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::core) enum Point {
    NotesPublished,
    RouterAdmitting,
    ResumeClaimed,
}

type Pause = Box<dyn FnOnce()>;

thread_local! {
    static PAUSE: RefCell<Option<(Point, Pause)>> = const { RefCell::new(None) };
}

pub(in crate::core) fn at(point: Point) {
    let pause = PAUSE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_some_and(|(target, _)| *target == point) {
            slot.take()
        } else {
            None
        }
    });
    if let Some((_, pause)) = pause {
        pause();
    }
}

fn pause_at(point: Point, pause: Pause) {
    PAUSE.set(Some((point, pause)));
}

fn overlap<R: Send>(operation: impl FnOnce(Pause) -> R + Send, compete: impl FnOnce()) -> R {
    thread::scope(|scope| {
        let (ready, reached) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let operation = scope.spawn(move || {
            operation(Box::new(move || {
                ready.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(2)).unwrap();
            }))
        });
        // The notes drain can take longer than two seconds to reach publication on a busy host.
        reached.recv_timeout(Duration::from_secs(10)).unwrap();
        compete();
        release.send(()).unwrap();
        operation.join().unwrap()
    })
}

fn assert_writer_busy(f: &Fixture) {
    let result = super::super::recycle_meeting_with_wait(
        &f.state,
        &f.hex,
        (FIRST, "Synthetic meeting".into()),
        false,
        &f.notes_lock,
        || Some(idle()),
        &mut None,
        std::time::Duration::ZERO,
        std::time::Duration::ZERO,
    );
    let Err(DeleteError::RefusedBusy(failure)) = result else {
        panic!("expected an active meeting writer to refuse recycle");
    };
    assert_eq!(
        failure.stage.details().0,
        DeleteStage::WriterClaims.details().0
    );
    assert!(busy(&failure.source));
    assert!(f.store().transactions().unwrap().is_empty());
}

#[test]
fn running_notes_keeps_the_writer_claim_through_publication() {
    for notes_first in [true, false] {
        let f = Fixture::new();
        let input = f.paused().prepare_notes(&f.state, &f.hex).unwrap();
        let settings = NotesSettings {
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..NotesSettings::default()
        };
        f.enqueue(&settings);
        let job = f.state.join(format!("local/notes-jobs/{FIRST}.json"));
        let summary = input.join("english-summary.json");
        let title = input.join("quick-title.json");
        let drain = || queue::drain_fake_summary(&f.state, &f.hex, &settings);
        if notes_first {
            let (running_job, published_summary, published_title) =
                (job.clone(), summary.clone(), title.clone());
            overlap(
                |pause| {
                    pause_at(
                        Point::NotesPublished,
                        Box::new(move || {
                            let row: Value =
                                serde_json::from_slice(&fs::read(running_job).unwrap()).unwrap();
                            assert_eq!(row["state"], "running");
                            assert_eq!(row["stage"], "publish");
                            assert!(published_summary.is_file());
                            assert!(published_title.is_file());
                            pause();
                        }),
                    );
                    drain()
                },
                || assert_writer_busy(&f),
            )
            .unwrap();
            let row: Value = serde_json::from_slice(&fs::read(&job).unwrap()).unwrap();
            assert_eq!(row["state"], "done");
            assert!(summary.is_file());
            assert!(title.is_file());
            f.recycle(false, idle).unwrap();
        } else {
            overlap(
                |pause| {
                    let mut pause = Some(pause);
                    f.recycle(false, || {
                        if let Some(pause) = pause.take() {
                            pause();
                        }
                        idle()
                    })
                },
                || assert!(busy(&drain().unwrap_err())),
            )
            .unwrap();
        }
        f.enqueue(&settings);
        drain().unwrap();
        assert!(!job.exists());
        assert!(!input.exists());
        assert!(meeting_parts::read(&f.state, FIRST).unwrap().is_none());
    }
}

#[test]
fn routing_admission_and_recycle_have_one_winner() {
    for route_first in [true, false] {
        let f = Fixture::new();
        let mut config = Config::default();
        config.features.indic_engine = true;
        config.labs.after_stop_language_routing = false;
        config.pipeline.profile = "experimental".into();
        config.pipeline.language_mode = "forced:hi".into();
        store_io::write(&f.state.join("config.json"), &config).unwrap();
        jobs::enqueue_in(&f.state, &f.hex, FIRST).unwrap();
        let pending = f.state.join(format!("local/router-queue/{FIRST}.json"));
        let work = f.state.join("local/router-work").join(FIRST);
        let output = f.state.join("local/transcripts").join(FIRST);
        let request = fs::read(&pending).unwrap();

        overlap(
            |pause| {
                let mut pause = Some(pause);
                if !route_first {
                    pause_at(Point::RouterAdmitting, pause.take().unwrap());
                }
                jobs::drain_fake_route(&f.state, &f.hex, |_, _| {
                    assert!(route_first, "recycled route reached the worker factory");
                    pause.take().unwrap()();
                    let mut command = Command::new(std::env::current_exe()?);
                    command.args(["--list", "routing_admission_and_recycle_have_one_winner"]);
                    Ok(command)
                })
            },
            || {
                if route_first {
                    assert_writer_busy(&f);
                } else {
                    f.recycle(false, idle).unwrap();
                }
            },
        )
        .unwrap();

        if route_first {
            let receipt: Value =
                serde_json::from_slice(&fs::read(work.join("attempt.json")).unwrap()).unwrap();
            assert_eq!(receipt["child"]["exit_code"], 0, "{}", receipt["child"]);
            assert_eq!(receipt["published_fallback"], true);
            assert!(output.join("transcript.segments.v1.json").is_file());
            assert_eq!(fs::read(&pending).unwrap(), request);
            f.recycle(false, idle).unwrap();
        }
        jobs::enqueue_in(&f.state, &f.hex, FIRST).unwrap();
        assert!(!pending.exists());
        assert!(!work.exists());
        assert!(!output.exists());
    }
}

#[test]
fn resume_save_and_recycle_have_one_winner() {
    let f = Fixture::new();
    let mut meeting = f.paused();
    overlap(
        |pause| {
            pause_at(Point::ResumeClaimed, pause);
            meeting.resume(&f.state, SECOND, 2000)
        },
        || assert_writer_busy(&f),
    )
    .unwrap();
    let saved = meeting_parts::read(&f.state, FIRST).unwrap().unwrap();
    assert_eq!(saved.phase, Phase::Recording);
    assert_eq!(saved.parts[1].id, SECOND);
    assert!(matches!(
        f.recycle(false, idle),
        Err(DeleteError::Refused(Eligibility::Recording))
    ));
    meeting.pause(&f.state).unwrap();

    overlap(
        |pause| {
            let mut pause = Some(pause);
            f.recycle(false, || {
                if let Some(pause) = pause.take() {
                    pause();
                }
                idle()
            })
        },
        || assert!(busy(&meeting.resume(&f.state, SECOND, 2000).unwrap_err())),
    )
    .unwrap();
    assert_eq!(
        meeting.resume(&f.state, SECOND, 2000).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(meeting_parts::list(&f.state).unwrap().is_empty());
    assert!(!meeting_parts::inputs(&f.state).join(FIRST).exists());
    assert_eq!(suppressed_ids(&f.state).unwrap().len(), 2);
}
