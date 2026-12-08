use super::*;
use serde_json::json;
use std::fs;
use store_io::WriteStage;

thread_local! {
    static FAIL_SAVE: Cell<usize> = const { Cell::new(0) };
    static FAIL_WRITE_AT: Cell<Option<WriteStage>> = const { Cell::new(None) };
}

pub(super) fn before_save() -> io::Result<()> {
    let remaining = FAIL_SAVE.get();
    FAIL_SAVE.set(remaining.saturating_sub(1));
    if remaining == 1 {
        return Err(io::Error::other("fixture save failed"));
    }
    Ok(())
}

pub(crate) fn fail_save<T>(nth: usize, run: impl FnOnce() -> T) -> T {
    FAIL_SAVE.set(nth);
    let result = run();
    assert_eq!(FAIL_SAVE.get(), 0, "fixture did not hit the save");
    result
}

pub(super) fn check_write_stage(stage: WriteStage) -> io::Result<()> {
    if FAIL_WRITE_AT.get() == Some(stage) {
        FAIL_WRITE_AT.set(None);
        return Err(io::Error::other("fixture journal write failed"));
    }
    Ok(())
}

fn fail_write_at<T>(stage: WriteStage, run: impl FnOnce() -> T) -> T {
    FAIL_WRITE_AT.set(Some(stage));
    let result = run();
    assert_eq!(FAIL_WRITE_AT.take(), None, "fixture did not hit {stage:?}");
    result
}

#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) value: Option<RegistryValue>,
    reads: usize,
    attempts: usize,
    pub(crate) writes: usize,
    edit: Option<RegistryValue>,
    deny: bool,
}

impl Backend for Fake {
    fn read(&mut self) -> io::Result<Option<RegistryValue>> {
        self.reads += 1;
        Ok(self.value.clone())
    }

    fn replace(
        &mut self,
        expected: Option<&RegistryValue>,
        replacement: Option<&RegistryValue>,
    ) -> std::result::Result<(), Error> {
        self.attempts += 1;
        if let Some(edit) = self.edit.take() {
            self.value = Some(edit);
        }
        if self.value.as_ref() != expected {
            return Err(Error::Conflict);
        }
        if self.deny {
            return Err(io::Error::other("fixture policy write failed").into());
        }
        if expected != replacement {
            self.value = replacement.cloned();
            self.writes += 1;
        }
        Ok(())
    }
}

#[test]
fn locked_load_bypasses_the_refresh_scope() {
    let root = tempfile::tempdir().unwrap();
    let session = Session::open(root.path()).unwrap();
    session.save(|journal| journal.generation = 2).unwrap();
    let _scope = file_reads::Scope::begin();
    assert_eq!(
        store_io::read::<Journal>(&session.path).unwrap().generation,
        2
    );
    session.save(|journal| journal.generation += 1).unwrap();
    drop(session);
    assert_eq!(load_in(root.path()).unwrap().generation, 3);
    fs::write(root.path().join("journal.json"), b"{").unwrap();
    assert!(matches!(load_in(root.path()), Err(INVALID)));
}

#[test]
fn no_ownership_requires_a_compatible_phase() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal.json");
    for (phase, valid) in [
        (Phase::Pending(Pending::PolicyUncertain), false),
        (Phase::Pending(Pending::PolicyFinalize), false),
        (Phase::Pending(Pending::ReverseFinalize), false),
        (Phase::Pending(Pending::Missing), true),
        (Phase::Pending(Pending::AwaitExit), true),
        (Phase::Failed(Failed::RejectedInstall), true),
        (Phase::Unmanaged, true),
    ] {
        store_io::write(
            &path,
            &Journal {
                phase,
                ..Journal::default()
            },
        )
        .unwrap();
        assert_eq!(load_in(root.path()).is_ok(), valid, "{phase:?}");
    }
}

#[test]
fn ownership_reads_the_pr_488_record_and_rejects_extra_raw_fields() {
    let fixture = r#"{"previous":{"kind":3,"data":[0,255,8]},"applied":true}"#;
    let owner: Ownership = serde_json::from_str(fixture).unwrap();
    assert!(owner.previous() == binary().as_ref() && !owner.is_pending());
    assert_eq!(serde_json::to_string(&owner).unwrap(), fixture);
    let mut invalid: serde_json::Value = serde_json::from_str(fixture).unwrap();
    invalid["previous"]["extra"] = json!(true);
    assert!(serde_json::from_value::<Ownership>(invalid).is_err());
}

fn dword(value: u32) -> Option<RegistryValue> {
    Some(RegistryValue {
        kind: 4,
        data: value.to_le_bytes().to_vec(),
    })
}

fn binary() -> Option<RegistryValue> {
    Some(RegistryValue {
        kind: 3,
        data: vec![0, 255, 8],
    })
}

#[test]
fn journal_round_trip_and_refusals() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(load_in(root.path()).unwrap().phase, Phase::Unmanaged);
    for prior in [None, dword(0), dword(1), dword(42), binary()] {
        let session = Session::open(root.path()).unwrap();
        session
            .save(|journal| {
                journal.generation += 1;
                journal.phase = Phase::Pending(Pending::PolicyUncertain);
                journal.ownership = Some(
                    serde_json::from_value(json!({
                        "previous": prior,
                        "applied": false
                    }))
                    .unwrap(),
                );
                journal.operation = Some(Operation {
                    generation: journal.generation,
                    direction: Direction::Apply,
                    expected: prior.clone(),
                    replacement: Some(disabled_value()),
                    outcome: Outcome::Intent,
                });
            })
            .unwrap();
        assert!(matches!(
            load_in(root.path()),
            Err(Phase::Pending(Pending::Busy))
        ));
        drop(session);
        let journal = load_in(root.path()).unwrap();
        assert!(journal.ownership.unwrap().previous() == prior.as_ref());
        assert!(journal.operation.unwrap().expected == prior);
        assert_eq!(journal.manifest_fingerprint, fingerprint());
    }
    let path = root.path().join("journal.json");
    let mut journal = serde_json::to_value(load_in(root.path()).unwrap()).unwrap();
    journal["schema"] = json!(2);
    store_io::write(&path, &journal).unwrap();
    assert!(matches!(load_in(root.path()), Err(INVALID)));
    journal["schema"] = json!(1);
    journal["operation"]
        .as_object_mut()
        .unwrap()
        .remove("expected");
    store_io::write(&path, &journal).unwrap();
    assert!(matches!(load_in(root.path()), Err(INVALID)));
    fs::write(path, b"{").unwrap();
    assert!(matches!(load_in(root.path()), Err(INVALID)));
}

#[test]
fn a_newer_journal_field_does_not_invalidate_a_downgrade() {
    let root = tempfile::tempdir().unwrap();
    let session = Session::open(root.path()).unwrap();
    session.save(|journal| journal.generation = 1).unwrap();
    drop(session);
    let path = root.path().join("journal.json");
    let mut journal = serde_json::to_value(load_in(root.path()).unwrap()).unwrap();
    journal["future"] = json!(true);
    store_io::write(&path, &journal).unwrap();
    assert_eq!(load_in(root.path()).unwrap().generation, 1);
}

#[test]
fn journal_replacement_is_complete() {
    use store_io::WriteStage::{Flush, Replace};
    let root = tempfile::tempdir().unwrap();
    let session = Session::open(root.path()).unwrap();
    session.save(|journal| journal.generation = 7).unwrap();
    let before = fs::read(&session.path).unwrap();
    let bytes = serde_json::to_vec_pretty(&Journal::default()).unwrap();
    for failure in [Flush, Replace] {
        let result = store_io::atomic_write_checked(&session.path, &bytes, |stage| {
            if stage == failure {
                return Err(io::Error::other("fixture replacement failed"));
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&session.path).unwrap(), before);
    }
    drop(session);
    assert_eq!(load_in(root.path()).unwrap().generation, 7);
}

#[test]
fn apply_round_trips_actual_prior() {
    for value in [None, dword(0), dword(1), dword(42), binary()] {
        let root = tempfile::tempdir().unwrap();
        let mut registry = Fake {
            value: value.clone(),
            ..Fake::default()
        };
        apply_in(root.path(), &mut registry).unwrap();
        let journal = load_in(root.path()).unwrap();
        assert!(journal.ownership.unwrap().previous() == value.as_ref());
        assert!(registry.value == dword(1));
    }
}

#[test]
fn pending_save_precedes_replace() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake {
        value: dword(0),
        ..Fake::default()
    };
    assert!(fail_save(1, || apply_in(root.path(), &mut registry)).is_err());
    assert!(registry.value == dword(0));
    assert_eq!(registry.attempts, 0);
    registry.edit = dword(1);
    assert!(matches!(
        apply_in(root.path(), &mut registry),
        Err(CONFLICT)
    ));
    let saved = load_in(root.path()).unwrap();
    assert!(saved.ownership.is_none() && saved.phase == Phase::Unmanaged);
    assert!(registry.value == dword(1));
    assert_eq!(registry.writes, 0);
}

#[test]
fn published_intent_is_uncertain_on_reopen() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake {
        value: binary(),
        ..Fake::default()
    };
    let result = fail_write_at(WriteStage::Published, || {
        apply_in(root.path(), &mut registry)
    });
    assert!(matches!(result, Err(UNCERTAIN)));

    let saved = load_in(root.path()).unwrap();
    assert_eq!(saved.phase, UNCERTAIN);
    let operation = saved.operation.unwrap();
    assert!(operation.direction == Direction::Apply && operation.outcome == Outcome::Intent);
    assert!(saved.ownership.unwrap().previous() == binary().as_ref());
    assert!(matches!(
        apply_in(root.path(), &mut registry),
        Err(UNCERTAIN)
    ));
    assert!(matches!(
        unmanage_in(root.path(), &mut registry),
        Err(UNCERTAIN)
    ));
    assert_eq!(registry.attempts, 0);
    assert!(registry.value == binary());
}

#[test]
fn session_refuses_new_saves_after_write_failure() {
    for stage in [
        WriteStage::Published,
        WriteStage::Flush,
        WriteStage::Replace,
    ] {
        let root = tempfile::tempdir().unwrap();
        let session = Session::open(root.path()).unwrap();
        session.save(|journal| journal.generation = 1).unwrap();
        let failure =
            fail_write_at(stage, || session.save(|journal| journal.generation = 2)).unwrap_err();
        assert_eq!(failure.to_string(), "fixture journal write failed");
        assert_eq!(session.journal.borrow().generation, 1);

        let error = session
            .save(|_| panic!("save changed the journal after {stage:?} failed"))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Hex policy journal write failed earlier in this session"
        );
        drop(session);
        let disk_generation = if stage == WriteStage::Published { 2 } else { 1 };
        assert_eq!(load_in(root.path()).unwrap().generation, disk_generation);
    }
}

#[test]
fn successful_receipt_recovers_failed_final_save() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake::default();
    assert!(matches!(
        fail_save(3, || apply_in(root.path(), &mut registry)),
        Err(APPLY_FINALIZE)
    ));
    let saved = load_in(root.path()).unwrap();
    assert!(saved.ownership.as_ref().unwrap().is_pending());
    assert!(saved.operation.as_ref().unwrap().outcome == Outcome::Succeeded);
    let path = root.path().join("journal.json");
    store_io::write(
        &path,
        &Journal {
            generation: 2,
            ..saved.clone()
        },
    )
    .unwrap();
    assert!(matches!(apply_in(root.path(), &mut registry), Err(INVALID)));
    store_io::write(&path, &saved).unwrap();
    registry.value = None;
    assert!(matches!(
        apply_in(root.path(), &mut registry),
        Err(CONFLICT)
    ));
    assert!(
        load_in(root.path())
            .unwrap()
            .ownership
            .unwrap()
            .is_pending()
    );
    registry.value = dword(1);
    apply_in(root.path(), &mut registry).unwrap();
    assert!(
        !load_in(root.path())
            .unwrap()
            .ownership
            .unwrap()
            .is_pending()
    );
    registry.value = None;
    assert!(matches!(
        apply_in(root.path(), &mut registry),
        Err(CONFLICT)
    ));
    assert_eq!(registry.attempts, 1);
}

#[test]
fn intent_alone_never_claims_one() {
    for deny in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut registry = Fake {
            deny,
            ..Fake::default()
        };
        assert!(matches!(
            fail_save(2, || apply_in(root.path(), &mut registry)),
            Err(UNCERTAIN)
        ));
        if deny {
            registry.value = dword(1);
        }
        assert!(load_in(root.path()).unwrap().operation.unwrap().outcome == Outcome::Intent);
        assert!(matches!(
            apply_in(root.path(), &mut registry),
            Err(UNCERTAIN)
        ));
        assert!(matches!(
            unmanage_in(root.path(), &mut registry),
            Err(UNCERTAIN)
        ));
        assert!(registry.value == dword(1));
        assert_eq!(registry.attempts, 1);
        assert_eq!(registry.writes, usize::from(!deny));
    }
}

#[test]
fn forward_refuses_a_saved_reverse_intent() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake::default();
    apply_in(root.path(), &mut registry).unwrap();
    let session = Session::open(root.path()).unwrap();
    session
        .save(|journal| {
            journal.phase = REVERSE_FINALIZE;
            let op = journal.operation.as_mut().unwrap();
            op.direction = Direction::Reverse;
            op.outcome = Outcome::Intent;
            std::mem::swap(&mut op.expected, &mut op.replacement);
        })
        .unwrap();
    drop(session);
    registry.value = None;
    assert!(matches!(
        apply_in(root.path(), &mut registry),
        Err(REVERSE_FINALIZE)
    ));
    assert_eq!(registry.attempts, 1);

    #[cfg(windows)]
    {
        let session = Session::open(root.path()).unwrap();
        assert_eq!(session.recover(&mut registry), Ok(true));
        assert_eq!(session.journal.borrow().phase, Phase::Unmanaged);
        assert_eq!(registry.attempts, 1);
    }
}

#[cfg(windows)]
#[test]
fn locked_recovery_never_enrolls_and_witness_follows_applied_ownership() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake::default();
    let session = Session::open(root.path()).unwrap();
    assert_eq!(session.recover(&mut registry), Ok(false));
    assert_eq!(registry.attempts, 0);
    assert!(!session.applied());
    assert!(session.witness_exit().is_err());
    drop(session);
    let session = Session::open(root.path()).unwrap();
    apply_locked(&session, &mut registry, true).unwrap();
    assert!(session.applied());
    assert!(!session.witnessed());
    assert_eq!(
        session.witness_exit(),
        Ok(Phase::Pending(Pending::AwaitLaunch))
    );
    drop(session);
    let session = Session::open(root.path()).unwrap();
    assert!(session.witnessed());
    assert_eq!(session.recover(&mut registry), Ok(false));
    assert_eq!(registry.attempts, 1);
}

#[test]
fn reverse_crash_matrix() {
    for (deny, fail_at) in [(true, 0), (false, 1), (false, 2), (false, 3), (false, 0)] {
        let root = tempfile::tempdir().unwrap();
        let mut registry = Fake::default();
        apply_in(root.path(), &mut registry).unwrap();
        registry.deny = deny;
        let result = fail_save(fail_at, || unmanage_in(root.path(), &mut registry));
        assert_eq!(result.is_err(), deny || fail_at != 0);
        if fail_at == 1 {
            assert_eq!(registry.attempts, 1);
        }
        registry.deny = false;
        if deny {
            let path = root.path().join("journal.json");
            let intent = fs::read(&path).unwrap();
            assert!(matches!(
                unmanage_in(root.path(), &mut registry),
                Err(REVERSE_FINALIZE)
            ));
            assert_eq!(fs::read(path).unwrap(), intent);
            assert!(registry.value == dword(1));
            registry.value = None;
        }
        let journal = unmanage_in(root.path(), &mut registry).unwrap();
        assert_eq!(journal.phase, Phase::Unmanaged);
        assert_eq!(journal.generation, 2);
        assert!(registry.value.is_none());
        assert_eq!(registry.attempts, 2);
        assert_eq!(registry.writes, if deny { 1 } else { 2 });
        apply_in(root.path(), &mut registry).unwrap();
        assert_eq!(load_in(root.path()).unwrap().generation, 3);
    }
}

#[test]
fn external_edit_after_reverse_is_preserved() {
    for (fail_at, forward) in [(2, false), (3, false), (3, true)] {
        for value in [None, dword(1), dword(17), binary()] {
            let root = tempfile::tempdir().unwrap();
            let mut registry = Fake {
                value: dword(42),
                ..Fake::default()
            };
            apply_in(root.path(), &mut registry).unwrap();
            let result = fail_save(fail_at, || unmanage_in(root.path(), &mut registry));
            assert!(matches!(result, Err(REVERSE_FINALIZE)));
            registry.value = value.clone();
            let reads_before = registry.reads;
            let result = if forward {
                apply_in(root.path(), &mut registry)
            } else {
                unmanage_in(root.path(), &mut registry)
            };
            if fail_at == 3 {
                assert_eq!(result.unwrap().phase, Phase::Unmanaged);
                assert_eq!(registry.reads, reads_before);
            } else {
                let expected = if value == dword(1) {
                    REVERSE_FINALIZE
                } else {
                    CONFLICT
                };
                assert_eq!(result.err(), Some(expected));
                assert!(load_in(root.path()).unwrap().ownership.is_some());
            }
            assert!(registry.value == value);
            assert_eq!(registry.attempts, 2);
        }
    }
}

#[test]
fn reverse_preserves_exact_prior() {
    for value in [None, binary()] {
        for deny in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut registry = Fake {
                value: value.clone(),
                ..Fake::default()
            };
            assert!(matches!(
                fail_save(3, || apply_in(root.path(), &mut registry)),
                Err(APPLY_FINALIZE)
            ));
            registry.deny = deny;
            let cleanup_save = if deny { 0 } else { 4 };
            assert!(matches!(
                fail_save(cleanup_save, || unmanage_in(root.path(), &mut registry)),
                Err(REVERSE_FINALIZE)
            ));
            let journal = load_in(root.path()).unwrap();
            assert!(journal.ownership.unwrap().previous() == value.as_ref());
            assert!(journal.operation.unwrap().replacement == value);
            if deny {
                assert!(matches!(
                    unmanage_in(root.path(), &mut registry),
                    Err(REVERSE_FINALIZE)
                ));
                registry.value = value.clone();
                assert!(matches!(
                    fail_save(1, || unmanage_in(root.path(), &mut registry)),
                    Err(REVERSE_FINALIZE)
                ));
                assert!(load_in(root.path()).unwrap().ownership.is_some());
            }
            assert!(registry.value == value);
            assert_eq!(
                unmanage_in(root.path(), &mut registry).unwrap().phase,
                Phase::Unmanaged
            );
            assert_eq!(registry.attempts, 2);
            assert_eq!(registry.writes, if deny { 1 } else { 2 });
        }
    }
}

#[test]
fn first_unmanage_cleans_up_an_already_restored_value() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = Fake {
        value: dword(42),
        ..Fake::default()
    };
    apply_in(root.path(), &mut registry).unwrap();
    registry.value = dword(42);
    assert_eq!(
        unmanage_in(root.path(), &mut registry).unwrap().phase,
        Phase::Unmanaged
    );
    assert!(load_in(root.path()).unwrap().ownership.is_none());
    assert!(registry.value == dword(42));
    assert_eq!(registry.attempts, 1);
}

#[test]
fn repeated_apply_in_one_read_scope_keeps_the_original_prior() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal.json");
    store_io::write(
        &path,
        &Journal {
            generation: 2,
            ..Journal::default()
        },
    )
    .unwrap();
    let _scope = file_reads::Scope::begin();
    assert_eq!(store_io::read::<Journal>(&path).unwrap().generation, 2);
    let mut registry = Fake {
        value: dword(42),
        ..Fake::default()
    };
    for _ in 0..2 {
        let journal = apply_in(root.path(), &mut registry).unwrap();
        assert_eq!(journal.generation, 3);
        assert!(journal.ownership.unwrap().previous() == dword(42).as_ref());
    }
    assert_eq!(registry.attempts, 1);
    fs::write(path, b"{").unwrap();
    assert!(matches!(apply_in(root.path(), &mut registry), Err(INVALID)));
}
