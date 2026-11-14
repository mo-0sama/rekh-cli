//! Single source of truth for state locations and environment lookups.
//!
//! The product is `rekh`; `SCOUT_*` variables and the `.scout` state directory are still
//! honoured as fallbacks so existing workspaces keep working without migration.

use std::env::VarError;
use std::path::{Path, PathBuf};

/// Current state directory name (per workspace and under `$HOME`).
pub const STATE_DIR: &str = ".rekh";
/// Pre-rename state directory name, used when it exists and `.rekh` does not.
pub const LEGACY_STATE_DIR: &str = ".scout";
/// Database file inside the state directory (file name unchanged for compatibility).
pub const DB_FILE: &str = "rekh.db";

/// Reads an environment variable by name, preferring `REKH_*` over legacy `SCOUT_*`.
pub fn env_var(name: &str) -> Result<String, VarError> {
    if let Some(suffix) = name.strip_prefix("SCOUT_") {
        if let Ok(v) = std::env::var(format!("REKH_{suffix}")) {
            return Ok(v);
        }
    } else if let Some(suffix) = name.strip_prefix("REKH_") {
        if let Ok(v) = std::env::var(name) {
            return Ok(v);
        }
        if let Ok(v) = std::env::var(format!("SCOUT_{suffix}")) {
            return Ok(v);
        }
    }
    std::env::var(name)
}

/// Name of the state directory directly under `base`: `.rekh`, or `.scout` when only the
/// legacy directory exists.
pub fn state_dir_name(base: &Path) -> &'static str {
    if !base.join(STATE_DIR).exists() && base.join(LEGACY_STATE_DIR).exists() {
        LEGACY_STATE_DIR
    } else {
        STATE_DIR
    }
}

/// `<root>/.rekh` (or the legacy `<root>/.scout` when that is what exists).
pub fn state_dir(root: &Path) -> PathBuf {
    root.join(state_dir_name(root))
}

/// SQLite store path for a workspace.
pub fn db_path(root: &Path) -> PathBuf {
    state_dir(root).join(DB_FILE)
}

/// Lock file guarding concurrent `tx` runs.
pub fn tx_lock_path(root: &Path) -> PathBuf {
    state_dir(root).join("tx.lock")
}

/// Speculative shadow-compile cache.
pub fn speculative_cache_path(root: &Path) -> PathBuf {
    state_dir(root).join("speculative_cache.json")
}

/// Per-user state directory (`~/.rekh`, or legacy `~/.scout` when only that exists).
pub fn home_state_dir(home: &Path) -> PathBuf {
    state_dir(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_rekh_and_falls_back_to_legacy_dir() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(state_dir(d.path()), d.path().join(".rekh"));
        std::fs::create_dir(d.path().join(".scout")).unwrap();
        assert_eq!(state_dir(d.path()), d.path().join(".scout"));
        std::fs::create_dir(d.path().join(".rekh")).unwrap();
        assert_eq!(state_dir(d.path()), d.path().join(".rekh"));
        assert!(db_path(d.path()).ends_with(".rekh/rekh.db"));
    }

    #[test]
    fn env_var_prefers_rekh_over_legacy() {
        std::env::set_var("SCOUT_PATHS_T1", "old");
        assert_eq!(env_var("REKH_PATHS_T1").unwrap(), "old");
        std::env::set_var("REKH_PATHS_T1", "new");
        assert_eq!(env_var("REKH_PATHS_T1").unwrap(), "new");
        assert_eq!(env_var("SCOUT_PATHS_T1").unwrap(), "new");
        assert!(env_var("REKH_PATHS_ABSENT").is_err());
    }
}
