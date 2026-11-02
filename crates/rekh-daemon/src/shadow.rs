use anyhow::{anyhow, Result};
use scout_core::Diagnostic;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type CachedDiags = Arc<Mutex<Option<(Instant, Vec<Diagnostic>)>>>;

/// Manages a detached shadow workspace in `.scout/shadow/` for speculative background checks.
#[derive(Clone)]
pub struct ShadowRunner {
    pub primary_root: PathBuf,
    pub shadow_root: PathBuf,
    pub cached_diagnostics: CachedDiags,
}

#[cfg(target_os = "macos")]
fn try_reflink(src: &Path, dst: &Path) -> Result<(), ()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_src = CString::new(src.as_os_str().as_bytes()).map_err(|_| ())?;
    let c_dst = CString::new(dst.as_os_str().as_bytes()).map_err(|_| ())?;

    let res = unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
    if res == 0 {
        Ok(())
    } else {
        Err(())
    }
}

#[cfg(not(target_os = "macos"))]
fn try_reflink(_src: &Path, _dst: &Path) -> Result<(), ()> {
    Err(())
}

fn copy_or_reflink_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    // Try reflink (e.g. APFS clonefile on macOS)
    if try_reflink(src, dst).is_ok() {
        return Ok(());
    }
    // Fall back to hard-link
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    // Fall back to standard copy
    fs::copy(src, dst)?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path, primary_root: &Path) {
    if !src.is_dir() {
        return;
    }
    let read = match fs::read_dir(src) {
        Ok(r) => r,
        Err(_) => return,
    };
    for entry in read.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git"
            || name == ".scout"
            || name == ".rekh"
            || name == "target"
            || name == "node_modules"
            || name == "bin"
            || name == "obj"
            || name == "dist"
            || name == "build"
            || name == "wwwroot"
        {
            continue;
        }
        if p.is_dir() {
            copy_dir_recursive(&p, dst, primary_root);
        } else if p.is_file() {
            if let Ok(rel) = p.strip_prefix(primary_root) {
                let target = dst.join(rel);
                let _ = copy_or_reflink_file(&p, &target);
            }
        }
    }
}

impl ShadowRunner {
    pub fn new(primary_root: &Path) -> Self {
        let shadow_root = scout_core::paths::state_dir(primary_root).join("shadow");
        Self {
            primary_root: primary_root.to_path_buf(),
            shadow_root,
            cached_diagnostics: Arc::new(Mutex::new(None)),
        }
    }

    /// Ensure the shadow workspace has all initial source files
    pub fn ensure_initialized(&self) -> Result<()> {
        if !self.shadow_root.exists() {
            fs::create_dir_all(&self.shadow_root)?;
        }

        let has_files = fs::read_dir(&self.shadow_root)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);

        if !has_files {
            copy_dir_recursive(&self.primary_root, &self.shadow_root, &self.primary_root);
        }

        Ok(())
    }

    /// Sync changed files from primary workspace to shadow workspace using reflink with copy fallback.
    pub fn sync_changed_files(&self, changed_paths: &[PathBuf]) -> Result<()> {
        let _ = self.ensure_initialized();

        for path in changed_paths {
            let rel = match path.strip_prefix(&self.primary_root) {
                Ok(r) => r,
                Err(_) => path.as_path(),
            };

            let src = self.primary_root.join(rel);
            let dst = self.shadow_root.join(rel);

            if src.is_file() {
                copy_or_reflink_file(&src, &dst)?;
            } else if !src.exists() && dst.exists() {
                let _ = fs::remove_file(&dst);
            }
        }

        Ok(())
    }

    /// Run background incremental build/check inside the shadow workspace.
    pub fn run_speculative_check(&self, check_cmd: &str) -> Result<Vec<Diagnostic>> {
        let _ = self.ensure_initialized();

        if !self.shadow_root.exists() {
            return Err(anyhow!("Shadow root does not exist"));
        }

        let parts: Vec<&str> = check_cmd.split_whitespace().collect();
        if parts.is_empty() {
            return Ok(Vec::new());
        }

        let output = Command::new(parts[0])
            .args(&parts[1..])
            .current_dir(&self.shadow_root)
            .output()?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{stdout}\n{stderr}");

        let parsed = scout_shell::parsers::parse(check_cmd, &combined);
        let diags = parsed.diagnostics;

        if let Ok(mut cache) = self.cached_diagnostics.lock() {
            *cache = Some((Instant::now(), diags.clone()));
        }

        Ok(diags)
    }

    /// Retrieve warm parsed diagnostics if checked within TTL (e.g. 30 seconds).
    pub fn get_warm_diagnostics(&self, ttl: Duration) -> Option<Vec<Diagnostic>> {
        if let Ok(cache) = self.cached_diagnostics.lock() {
            if let Some((ts, ref diags)) = *cache {
                if ts.elapsed() <= ttl {
                    return Some(diags.clone());
                }
            }
        }
        None
    }

    /// Explicitly cache warm diagnostics (for testing or fast injection).
    pub fn set_warm_diagnostics(&self, diags: Vec<Diagnostic>) {
        if let Ok(mut cache) = self.cached_diagnostics.lock() {
            *cache = Some((Instant::now(), diags));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shadow_runner_init_and_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let primary = tmp.path();
        let file_a = primary.join("src").join("main.rs");
        fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        fs::write(&file_a, "fn main() {}").unwrap();

        let runner = ShadowRunner::new(primary);
        assert!(runner
            .sync_changed_files(std::slice::from_ref(&file_a))
            .is_ok());

        let shadow_file = runner.shadow_root.join("src").join("main.rs");
        assert!(shadow_file.exists());
        assert_eq!(fs::read_to_string(shadow_file).unwrap(), "fn main() {}");

        // Test warm diagnostics cache
        let diag = Diagnostic {
            severity: scout_core::Severity::Error,
            code: Some("E0425".to_string()),
            file: Some("src/main.rs".to_string()),
            line: Some(2),
            col: Some(5),
            message: "cannot find function".to_string(),
        };
        runner.set_warm_diagnostics(vec![diag.clone()]);
        let warm = runner.get_warm_diagnostics(Duration::from_secs(10));
        assert!(warm.is_some());
        assert_eq!(warm.unwrap().len(), 1);
    }
}
