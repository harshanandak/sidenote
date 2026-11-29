use super::*;
use serde_json::json;
use std::fs;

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
