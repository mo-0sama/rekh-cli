//! Cache keys for command results. A build or test result is reusable exactly when the
//! sources it read are unchanged, which for a git workspace is HEAD + the working-tree
//! diff + untracked files.

use regex::Regex;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;
use xxhash_rust::xxh3::Xxh3;

/// Commands whose result depends only on workspace content (builds, tests, linters,
/// read-only git). Anything that runs, installs or publishes is never cached.
pub fn is_cacheable(command: &str) -> bool {
    static PURE: OnceLock<Regex> = OnceLock::new();
    static IMPURE: OnceLock<Regex> = OnceLock::new();
    let pure = PURE.get_or_init(|| {
        Regex::new(
            r"\b(build|test|check|clippy|lint|vet|tsc|jest|vitest|pytest|eslint|fmt --check)\b",
        )
        .unwrap()
    });
    let impure = IMPURE.get_or_init(|| {
        Regex::new(r"\b(run|install|add|publish|push|deploy|watch|serve|start|update|upgrade|curl|wget)\b|--watch").expect("valid regex literal")
    });
    pure.is_match(command) && !impure.is_match(command)
}

/// Fingerprint of the workspace state, or `None` outside a git repo with commits.
pub fn workspace(cwd: &Path) -> Option<u64> {
    let git = |args: &[&str]| -> Option<Vec<u8>> {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    };

    let mut h = Xxh3::new();
    h.update(&git(&["rev-parse", "HEAD"])?);
    h.update(&git(&["diff", "HEAD", "--no-color"])?);
    let untracked = git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    for path in untracked.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        h.update(path);
        if let Ok(meta) = fs::metadata(cwd.join(String::from_utf8_lossy(path).as_ref())) {
            h.update(&meta.len().to_le_bytes());
            if let Ok(t) = meta.modified() {
                let nanos = t
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                h.update(&nanos.to_le_bytes());
            }
        }
    }
    Some(h.digest())
}

#[cfg(test)]
mod tests {
    use super::is_cacheable;

    #[test]
    fn classifies_commands() {
        assert!(is_cacheable("cargo test"));
        assert!(is_cacheable("dotnet build -c Release"));
        assert!(is_cacheable("npx tsc --noEmit"));
        assert!(!is_cacheable("cargo run"));
        assert!(!is_cacheable("npm install"));
        assert!(!is_cacheable("vitest --watch"));
        assert!(!is_cacheable("ls -la"));
    }
}
