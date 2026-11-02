use scout_search::git_changed_files;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn changed_files_work_from_a_subdirectory_and_reject_option_like_revs() {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path();
    git(top, &["init", "-q"]);
    git(top, &["config", "user.name", "T"]);
    git(top, &["config", "user.email", "t@e.x"]);
    git(top, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(top.join("svc/src")).unwrap();
    fs::write(top.join("svc/src/a.rs"), "fn a(){}\n").unwrap();
    fs::write(top.join("other.rs"), "fn o(){}\n").unwrap();
    git(top, &["add", "."]);
    git(top, &["commit", "-q", "-m", "init"]);
    fs::write(top.join("svc/src/a.rs"), "fn a(){1;}\n").unwrap();
    fs::write(top.join("svc/src/é ü.rs"), "fn u(){}\n").unwrap();
    fs::write(top.join("other.rs"), "fn o(){1;}\n").unwrap();

    let svc = top.join("svc");
    let set = git_changed_files(&svc, true, None).unwrap();
    assert!(set.contains(Path::new("src/a.rs")), "{set:?}");
    assert!(set.contains(Path::new("src/é ü.rs")), "{set:?}");
    assert!(!set.iter().any(|p| p.ends_with("other.rs")), "{set:?}");

    let since = git_changed_files(&svc, false, Some("HEAD")).unwrap();
    assert!(since.contains(Path::new("src/a.rs")), "{since:?}");

    assert!(git_changed_files(&svc, false, Some("--output=/tmp/scout_pwn")).is_err());
    assert!(!Path::new("/tmp/scout_pwn").exists());
}
