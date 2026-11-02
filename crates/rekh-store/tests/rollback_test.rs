use scout_store::{SnapshotMode, WorkspaceRollbackGuard};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use tempfile::tempdir;

#[test]
fn test_01_rollback_guard_restores_modified_file_on_drop() {
    let td = tempdir().unwrap();
    let file = td.path().join("source.rs");
    fs::write(&file, b"original content").unwrap();

    {
        let _guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&file)).unwrap();
        fs::write(&file, b"corrupted content").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"corrupted content");
    } // guard drops here without disarm -> rollback

    assert_eq!(fs::read(&file).unwrap(), b"original content");
}

#[test]
fn test_02_rollback_guard_restores_multiple_files_across_directories() {
    let td = tempdir().unwrap();
    let sub = td.path().join("subdir");
    fs::create_dir_all(&sub).unwrap();

    let f1 = td.path().join("file1.txt");
    let f2 = sub.join("file2.txt");
    fs::write(&f1, b"aaa").unwrap();
    fs::write(&f2, b"bbb").unwrap();

    {
        let _guard = WorkspaceRollbackGuard::snapshot(&[f1.clone(), f2.clone()]).unwrap();
        fs::write(&f1, b"modified_aaa").unwrap();
        fs::write(&f2, b"modified_bbb").unwrap();
    }

    assert_eq!(fs::read(&f1).unwrap(), b"aaa");
    assert_eq!(fs::read(&f2).unwrap(), b"bbb");
}

#[test]
fn test_03_rollback_guard_deletes_newly_created_file() {
    let td = tempdir().unwrap();
    let new_file = td.path().join("generated.rs");
    assert!(!new_file.exists());

    {
        let _guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&new_file)).unwrap();
        // File is created during transaction
        fs::write(&new_file, b"fn generated() {}").unwrap();
        assert!(new_file.exists());
    } // guard drops -> must delete new_file

    assert!(
        !new_file.exists(),
        "Newly created file must be cleaned up on rollback"
    );
}

#[test]
fn test_04_rollback_guard_dynamic_record_created_file() {
    let td = tempdir().unwrap();
    let initial_file = td.path().join("init.rs");
    let dynamic_file = td.path().join("dynamic.rs");
    fs::write(&initial_file, b"initial").unwrap();

    {
        let mut guard =
            WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&initial_file)).unwrap();
        fs::write(&initial_file, b"modified_init").unwrap();

        // Dynamically create a file and record it
        fs::write(&dynamic_file, b"dynamically added").unwrap();
        guard.record_created_file(&dynamic_file);
        assert!(dynamic_file.exists());
    }

    assert_eq!(fs::read(&initial_file).unwrap(), b"initial");
    assert!(
        !dynamic_file.exists(),
        "Dynamically recorded created file must be removed"
    );
}

#[test]
fn test_05_disarm_commits_all_modifications_and_new_files() {
    let td = tempdir().unwrap();
    let existing_file = td.path().join("persist.rs");
    let created_file = td.path().join("created.rs");
    fs::write(&existing_file, b"old bytes").unwrap();

    {
        let guard =
            WorkspaceRollbackGuard::snapshot(&[existing_file.clone(), created_file.clone()])
                .unwrap();
        fs::write(&existing_file, b"new bytes").unwrap();
        fs::write(&created_file, b"new file bytes").unwrap();

        guard.disarm(); // Commit modifications!
    }

    assert_eq!(fs::read(&existing_file).unwrap(), b"new bytes");
    assert_eq!(fs::read(&created_file).unwrap(), b"new file bytes");
}

#[test]
fn test_06_crash_safe_rollback_on_panic_catch_unwind() {
    let td = tempdir().unwrap();
    let target = td.path().join("panic_target.rs");
    let created = td.path().join("panic_created.rs");
    fs::write(&target, b"safe original").unwrap();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _guard = WorkspaceRollbackGuard::snapshot(&[target.clone(), created.clone()]).unwrap();
        fs::write(&target, b"unsafe corrupt").unwrap();
        fs::write(&created, b"unwanted").unwrap();
        panic!("simulated compiler or executor panic!");
    }));

    assert!(result.is_err(), "Thread panic must be caught");
    assert_eq!(
        fs::read(&target).unwrap(),
        b"safe original",
        "Bytes must match original exactly"
    );
    assert!(!created.exists(), "Created file must be purged after panic");
}

#[test]
fn test_07_rollback_restores_file_deleted_during_transaction() {
    let td = tempdir().unwrap();
    let doomed = td.path().join("doomed.rs");
    fs::write(&doomed, b"i should survive").unwrap();

    {
        let _guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&doomed)).unwrap();
        fs::remove_file(&doomed).unwrap();
        assert!(!doomed.exists());
    }

    assert!(doomed.exists());
    assert_eq!(fs::read(&doomed).unwrap(), b"i should survive");
}

#[test]
fn test_08_empty_file_and_binary_file_restoration() {
    let td = tempdir().unwrap();
    let empty_file = td.path().join("empty.txt");
    let bin_file = td.path().join("data.bin");
    let binary_data: Vec<u8> = (0..=255).cycle().take(65536).collect();

    fs::write(&empty_file, b"").unwrap();
    fs::write(&bin_file, &binary_data).unwrap();

    {
        let _guard =
            WorkspaceRollbackGuard::snapshot(&[empty_file.clone(), bin_file.clone()]).unwrap();
        fs::write(&empty_file, b"not empty anymore").unwrap();
        fs::write(&bin_file, b"short binary").unwrap();
    }

    assert_eq!(fs::read(&empty_file).unwrap(), b"");
    assert_eq!(fs::read(&bin_file).unwrap(), binary_data);
}

#[test]
fn test_09_disk_spill_mode_restores_correctly() {
    let td = tempdir().unwrap();
    let file = td.path().join("spill.bin");
    let data = vec![0x42u8; 1024 * 1024]; // 1 MB
    fs::write(&file, &data).unwrap();

    {
        // Force disk backup mode
        let _guard = WorkspaceRollbackGuard::snapshot_with_mode(
            std::slice::from_ref(&file),
            SnapshotMode::Disk,
        )
        .unwrap();
        fs::write(&file, b"corrupted on disk").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"corrupted on disk");
    }

    assert_eq!(fs::read(&file).unwrap(), data);
}

#[test]
fn test_10_lazy_file_snapshot_mid_transaction() {
    let td = tempdir().unwrap();
    let f1 = td.path().join("f1.rs");
    let f2 = td.path().join("f2.rs");
    fs::write(&f1, b"f1 original").unwrap();
    fs::write(&f2, b"f2 original").unwrap();

    {
        let mut guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&f1)).unwrap();
        fs::write(&f1, b"f1 modified").unwrap();

        // Lazily add f2
        guard.snapshot_file(&f2).unwrap();
        fs::write(&f2, b"f2 modified").unwrap();
    }

    assert_eq!(fs::read(&f1).unwrap(), b"f1 original");
    assert_eq!(fs::read(&f2).unwrap(), b"f2 original");
}
