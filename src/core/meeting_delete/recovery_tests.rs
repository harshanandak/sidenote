use super::*;
use crate::desktop::startup::recovery::{Admission, preflight};

#[test]
fn recovery_enforces_a_combined_receipt_budget() {
    let root = tempfile::tempdir().unwrap();
    let mut receipt = Receipt {
        title: "x".repeat(700 * 1024),
        ids: BTreeSet::new(),
        deleted_ms: 0,
        phase: Phase::Restored,
        transaction: String::new(),
        members: vec![],
        hex_inputs: vec![],
        moved: vec![],
    };
    for index in 1..=3 {
        receipt.transaction = format!("{index:032x}");
        let dir = root
            .path()
            .join("local/deleted-meetings")
            .join(&receipt.transaction);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("receipt.json"),
            Storage::journal_bytes(&receipt).unwrap(),
        )
        .unwrap();
        if index == 2 {
            assert!(!recovery_pending(root.path()).unwrap());
        }
    }
    assert!(recovery_pending(root.path()).is_err());
}

#[cfg(unix)]
#[test]
fn recovery_reads_the_original_records_during_a_directory_swap() {
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("journal");
    let original = root.path().join("original");
    let replacement = root.path().join("replacement");
    let id = "a".repeat(32);
    let receipt = Path::new(&id).join("receipt.json");
    let intent = format!("{id}.intent.json");
    for (dir, phase) in [(&journal, Phase::Deleting), (&replacement, Phase::Restored)] {
        fs::create_dir_all(dir.join(&id)).unwrap();
        let record = Receipt {
            title: "Synthetic meeting".into(),
            ids: BTreeSet::new(),
            deleted_ms: 0,
            phase,
            transaction: id.clone(),
            members: vec![],
            hex_inputs: vec![],
            moved: vec![],
        };
        fs::write(dir.join(&receipt), Storage::journal_bytes(&record).unwrap()).unwrap();
        fs::write(dir.join(&intent), serde_json::to_vec(&phase).unwrap()).unwrap();
    }
    let mut seen = Vec::new();
    recovery_scan(&journal, 2, |scan, entry| {
        fs::rename(&journal, &original)?;
        fs::rename(&replacement, &journal)?;
        let name = entry.file_name();
        let phase = if name == id.as_str() {
            let bytes = scan.read(&receipt, 4096)?;
            Storage::validate_receipt(&id, serde_json::from_slice(&bytes)?)?.phase
        } else {
            serde_json::from_slice(&scan.read(Path::new(&name), 4096)?)?
        };
        fs::rename(&journal, &replacement)?;
        fs::rename(&original, &journal)?;
        seen.push(phase);
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [Phase::Deleting, Phase::Deleting]);
}

#[cfg(unix)]
#[test]
fn unix_recovery_entries_keep_reading_the_open_directory_during_a_swap() {
    use std::os::unix::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("journal");
    let original = root.path().join("original");
    fs::create_dir(&journal).unwrap();
    fs::write(journal.join("kept"), "").unwrap();
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(&journal)
        .unwrap();
    let entries = UnixRecoveryEntries::open(&handle).unwrap();
    fs::rename(&journal, &original).unwrap();
    fs::create_dir(&journal).unwrap();
    fs::write(journal.join("swapped"), "").unwrap();
    let names = entries
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [std::ffi::OsString::from("kept")]);
}

#[cfg(unix)]
#[test]
fn recovery_refuses_linked_receipts_and_transaction_directories() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("journal");
    let transaction = journal.join("transaction");
    fs::create_dir_all(&transaction).unwrap();
    let source = root.path().join("source");
    fs::write(&source, b"record").unwrap();
    let read = || {
        recovery_scan(&journal, 1, |scan, _| {
            scan.read(Path::new("transaction/receipt.json"), 32)
                .map(drop)
        })
    };
    let receipt = transaction.join("receipt.json");
    fs::hard_link(&source, &receipt).unwrap();
    assert!(read().is_err());
    fs::remove_file(&receipt).unwrap();
    symlink(&source, &receipt).unwrap();
    assert!(read().is_err());
    fs::remove_file(&receipt).unwrap();
    fs::rename(&source, &receipt).unwrap();
    read().unwrap();
    let moved = root.path().join("moved");
    fs::rename(&transaction, &moved).unwrap();
    symlink(&moved, &transaction).unwrap();
    assert!(read().is_err());
}

#[cfg(unix)]
#[test]
fn recovery_rejects_a_swapped_directory_symlink() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("memory/settle-log");
    fs::create_dir_all(&journal).unwrap();
    fs::write(journal.join("record"), "").unwrap();
    let old = root.path().join("original");
    let empty = root.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let result = recovery_scan(&journal, RECOVERY_LIMIT, |_, _| {
        fs::rename(&journal, &old)?;
        symlink(&empty, &journal)
    });
    assert!(result.is_err());
    assert!(super::super::settle::recovery_pending(root.path()).is_err());
}

#[test]
fn recovery_withholds_restoring_and_still_hidden_restored_receipts() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let transaction = "a".repeat(32);
    let dir = state.join("local/deleted-meetings").join(&transaction);
    fs::create_dir_all(&dir).unwrap();
    let mut receipt = Receipt {
        title: "Synthetic meeting".into(),
        ids: ["1800000000000-1".into()].into(),
        deleted_ms: 0,
        phase: Phase::Restoring,
        transaction,
        members: vec![],
        hex_inputs: vec![],
        moved: vec![],
    };
    let path = dir.join("receipt.json");
    fs::write(&path, Storage::journal_bytes(&receipt).unwrap()).unwrap();
    assert_eq!(preflight(state), Admission::Pending);
    receipt.phase = Phase::Restored;
    fs::write(&path, Storage::journal_bytes(&receipt).unwrap()).unwrap();
    assert_eq!(preflight(state), Admission::Clean);
    fs::write(
        suppression_path(state),
        serde_json::to_vec(&BTreeMap::from([("1800000000000-1", receipt.transaction)])).unwrap(),
    )
    .unwrap();
    assert_eq!(preflight(state), Admission::Pending);
}

#[test]
fn recovery_withholds_a_busy_lock() {
    let root = tempfile::tempdir().unwrap();
    for path in ["local/settle-log.lock", "local/deleted-meetings.lock"] {
        let _held = MeetingClaim::try_lock(&root.path().join(path)).unwrap();
        assert_eq!(preflight(root.path()), Admission::Unknown);
    }
}

#[test]
fn recovery_does_not_ignore_unreadable_suppression_or_create_locks() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(preflight(root.path()), Admission::Clean);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    let suppression = suppression_path(root.path());
    fs::create_dir_all(&suppression).unwrap();
    assert_eq!(preflight(root.path()), Admission::Unknown);
}
