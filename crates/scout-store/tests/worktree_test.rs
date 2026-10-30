use scout_store::{resolve_store_dir, Store};
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_worktree_resolves_store_to_main_tree() {
    let td = tempdir().unwrap();
    let main_repo = td.path().join("main_repo");
    std::fs::create_dir_all(&main_repo).unwrap();

    // Initialize git repository
    assert!(Command::new("git")
        .args(["init"])
        .current_dir(&main_repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "TestUser"])
        .current_dir(&main_repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&main_repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "--allow-empty", "-m", "initial commit"])
        .current_dir(&main_repo)
        .status()
        .unwrap()
        .success());

    // Add a linked git worktree
    let worktree_dir = td.path().join("worktree_1");
    assert!(Command::new("git")
        .args(["worktree", "add", worktree_dir.to_str().unwrap()])
        .current_dir(&main_repo)
        .status()
        .unwrap()
        .success());

    let canon_main = main_repo.canonicalize().unwrap();
    let expected_store = canon_main.join(".scout");

    // Test resolve_store_dir from worktree
    let resolved = resolve_store_dir(&worktree_dir);
    let resolved_canon = resolved.canonicalize().unwrap_or(resolved);
    assert_eq!(resolved_canon, expected_store);

    // Test Store::open from worktree opens in main repo
    let store = Store::open(&worktree_dir).unwrap();
    let store_dir_canon = store
        .dir()
        .canonicalize()
        .unwrap_or_else(|_| store.dir().to_path_buf());
    assert_eq!(store_dir_canon, expected_store);
    assert!(expected_store.join("scout.db").exists());
}
