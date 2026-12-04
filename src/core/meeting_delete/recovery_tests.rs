use super::*;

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
fn recovery_rejects_a_swapped_directory_symlink() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let journal = root.path().join("memory/settle-log");
    fs::create_dir_all(&journal).unwrap();
    fs::write(journal.join("record"), "").unwrap();
    let old = root.path().join("original");
    let empty = root.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let result = recovery_scan(&journal, RECOVERY_LIMIT, |_| {
        fs::rename(&journal, &old)?;
        symlink(&empty, &journal)
    });
    assert!(result.is_err());
    assert!(super::super::settle::recovery_pending(root.path()).is_err());
}
