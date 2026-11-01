//! RAII WorkspaceRollbackGuard: crash-safe, byte-for-byte workspace rollback guard.

use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::path::{Path, PathBuf};

/// Default byte threshold for spilling file backups from memory to disk (8 MB).
pub const DEFAULT_DISK_SPILL_THRESHOLD: usize = 8 * 1024 * 1024;

/// Mode defining how file snapshots are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotMode {
    /// Keep all file snapshots in memory (fastest, ideal for source code).
    Memory,
    /// Store all snapshots in temporary backup files on disk.
    Disk,
    /// Keep files <= threshold in memory, spill files > threshold to disk.
    Auto { threshold_bytes: usize },
}

impl Default for SnapshotMode {
    fn default() -> Self {
        Self::Auto {
            threshold_bytes: DEFAULT_DISK_SPILL_THRESHOLD,
        }
    }
}

/// Internal representation of a single file's backup.
#[derive(Debug)]
enum FileBackup {
    Memory(Vec<u8>),
    Disk(PathBuf),
}

/// RAII transaction guard that captures a snapshot of workspace files and automatically
/// restores them (and deletes any newly created files) unless explicitly `disarm()`ed.
pub struct WorkspaceRollbackGuard {
    /// Original bytes or disk backups for files that existed at snapshot creation.
    backups: HashMap<PathBuf, FileBackup>,
    /// Files that did NOT exist before the snapshot; must be removed on rollback.
    created_files: HashSet<PathBuf>,
    /// Temporary files created for on-disk backups.
    disk_temp_files: Vec<PathBuf>,
    /// Temporary directory holding disk backups (if any were created).
    temp_dir: Option<PathBuf>,
    /// Storage mode.
    mode: SnapshotMode,
    /// Whether the guard has been committed/disarmed.
    disarmed: bool,
}

// Ensure UnwindSafe for panic recovery inside catch_unwind
impl UnwindSafe for WorkspaceRollbackGuard {}
impl RefUnwindSafe for WorkspaceRollbackGuard {}

impl WorkspaceRollbackGuard {
    /// Captures a snapshot of the given target file paths using default storage mode (`Auto`).
    pub fn snapshot(paths: &[PathBuf]) -> Result<Self> {
        Self::snapshot_with_mode(paths, SnapshotMode::default())
    }

    /// Captures a snapshot of the given target file paths with a specific `SnapshotMode`.
    pub fn snapshot_with_mode(paths: &[PathBuf], mode: SnapshotMode) -> Result<Self> {
        let mut guard = Self {
            backups: HashMap::with_capacity(paths.len()),
            created_files: HashSet::new(),
            disk_temp_files: Vec::new(),
            temp_dir: None,
            mode,
            disarmed: false,
        };

        for path in paths {
            guard.snapshot_file(path)?;
        }

        Ok(guard)
    }

    /// Snapshots a single file into the guard.
    /// If the file exists, its content is backed up.
    /// If the file does not exist, it is tracked as a `created_file` candidate.
    pub fn snapshot_file<P: AsRef<Path>>(&mut self, path: P) -> Result<()> {
        let p = path.as_ref().to_path_buf();
        if self.backups.contains_key(&p) || self.created_files.contains(&p) {
            return Ok(());
        }

        if p.exists() && p.is_file() {
            let metadata = fs::metadata(&p)
                .with_context(|| format!("Reading metadata for {}", p.display()))?;
            let file_size = metadata.len() as usize;

            let should_spill = match self.mode {
                SnapshotMode::Memory => false,
                SnapshotMode::Disk => true,
                SnapshotMode::Auto { threshold_bytes } => file_size > threshold_bytes,
            };

            if should_spill {
                let temp_backup = self.create_disk_backup(&p)?;
                self.backups.insert(p, FileBackup::Disk(temp_backup));
            } else {
                let bytes = fs::read(&p)
                    .with_context(|| format!("Failed to read target file {}", p.display()))?;
                self.backups.insert(p, FileBackup::Memory(bytes));
            }
        } else if !p.exists() {
            self.created_files.insert(p);
        }
        Ok(())
    }

    /// Explicitly registers a newly created file.
    /// If rollback occurs, this file will be deleted from disk.
    pub fn record_created_file<P: AsRef<Path>>(&mut self, path: P) {
        let p = path.as_ref().to_path_buf();
        if !self.backups.contains_key(&p) {
            self.created_files.insert(p);
        }
    }

    /// Commits the modifications and disarms the guard.
    /// Once disarmed, `Drop` will NOT restore files or delete created files.
    pub fn disarm(mut self) {
        self.disarmed = true;
        self.cleanup_disk_temp_files();
    }

    /// Returns whether the guard has been disarmed.
    pub fn is_disarmed(&self) -> bool {
        self.disarmed
    }

    /// Executes rollback immediately.
    /// Restores all original files and removes all created files.
    pub fn rollback_now(&mut self) -> io::Result<()> {
        // 1. Restore all original files
        for (target_path, backup) in &self.backups {
            if let Some(parent) = target_path.parent() {
                if !parent.exists() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            match backup {
                FileBackup::Memory(bytes) => {
                    fs::write(target_path, bytes)?;
                }
                FileBackup::Disk(temp_path) => {
                    if temp_path.exists() {
                        fs::copy(temp_path, target_path)?;
                    }
                }
            }
        }

        // 2. Remove all created files
        for created_path in &self.created_files {
            if created_path.exists() {
                if created_path.is_file() || created_path.is_symlink() {
                    let _ = fs::remove_file(created_path);
                } else if created_path.is_dir() {
                    let _ = fs::remove_dir_all(created_path);
                }
            }
        }

        Ok(())
    }

    /// Internal helper: creates a disk backup for a target file.
    fn create_disk_backup(&mut self, target: &Path) -> Result<PathBuf> {
        let temp_dir = if let Some(ref d) = self.temp_dir {
            d.clone()
        } else {
            let base = std::env::temp_dir().join(format!(
                "scout_rollback_{}_{}",
                std::process::id(),
                xxhash_rust::xxh3::xxh3_64(target.to_string_lossy().as_bytes())
            ));
            fs::create_dir_all(&base)?;
            self.temp_dir = Some(base.clone());
            base
        };

        let temp_file = temp_dir.join(format!(
            "backup_{:x}.bak",
            xxhash_rust::xxh3::xxh3_64(target.to_string_lossy().as_bytes())
        ));
        fs::copy(target, &temp_file)?;
        self.disk_temp_files.push(temp_file.clone());
        Ok(temp_file)
    }

    /// Internal helper: deletes all temporary backup files created on disk.
    fn cleanup_disk_temp_files(&mut self) {
        for f in &self.disk_temp_files {
            let _ = fs::remove_file(f);
        }
        self.disk_temp_files.clear();
        if let Some(ref d) = self.temp_dir {
            let _ = fs::remove_dir_all(d);
        }
        self.temp_dir = None;
    }
}

impl Drop for WorkspaceRollbackGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            let _ = self.rollback_now();
        }
        self.cleanup_disk_temp_files();
    }
}
