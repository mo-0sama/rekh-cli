use anyhow::Result;
use rusqlite::{params, Connection};
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalCoupling {
    pub file_a: String,
    pub file_b: String,
    pub co_commits: usize,
    pub total_a: usize,
    pub total_b: usize,
    pub confidence: f64,
    pub lift: f64,
}

/// Mine git history to compute association rules and co-change coupling between files.
pub fn mine_git_history(root: &Path, max_commits: usize) -> Result<Vec<TemporalCoupling>> {
    let out = Command::new("git")
        .args([
            "log",
            "--name-only",
            "--format=COMMIT:%H",
            &format!("-n{max_commits}"),
        ])
        .current_dir(root)
        .stderr(Stdio::null())
        .output()?;

    if !out.status.success() {
        return Ok(Vec::new());
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut commits: Vec<Vec<String>> = Vec::new();
    let mut current_commit: Vec<String> = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("COMMIT:") {
            if !current_commit.is_empty() {
                // Filter out mega commits (> 30 files) to eliminate formatting noise
                if current_commit.len() <= 30 {
                    commits.push(current_commit);
                }
                current_commit = Vec::new();
            }
        } else {
            current_commit.push(line.to_string());
        }
    }
    if !current_commit.is_empty() && current_commit.len() <= 30 {
        commits.push(current_commit);
    }

    let total_commits = commits.len();
    if total_commits == 0 {
        return Ok(Vec::new());
    }

    let mut file_commit_count: HashMap<String, usize> = HashMap::new();
    let mut pair_commit_count: HashMap<(String, String), usize> = HashMap::new();

    for commit in commits {
        let mut unique_files: Vec<String> = commit;
        unique_files.sort_unstable();
        unique_files.dedup();

        for f in &unique_files {
            *file_commit_count.entry(f.clone()).or_default() += 1;
        }

        for i in 0..unique_files.len() {
            for j in (i + 1)..unique_files.len() {
                let a = &unique_files[i];
                let b = &unique_files[j];
                *pair_commit_count.entry((a.clone(), b.clone())).or_default() += 1;
                *pair_commit_count.entry((b.clone(), a.clone())).or_default() += 1;
            }
        }
    }

    let mut rules = Vec::new();
    for ((a, b), co) in pair_commit_count {
        if co < 3 {
            continue;
        }
        let total_a = file_commit_count.get(&a).copied().unwrap_or(co);
        let total_b = file_commit_count.get(&b).copied().unwrap_or(co);

        let confidence = (co as f64) / (total_a as f64);
        let lift = ((co as f64) * (total_commits as f64)) / ((total_a as f64) * (total_b as f64));

        if confidence >= 0.65 {
            rules.push(TemporalCoupling {
                file_a: a,
                file_b: b,
                co_commits: co,
                total_a,
                total_b,
                confidence,
                lift,
            });
        }
    }

    Ok(rules)
}

/// Index temporal coupling association rules into the workspace store.
pub fn index_temporal_coupling(store: &Store, root: &Path) -> Result<usize> {
    let rules = mine_git_history(root, 500)?;
    let conn = store.conn();

    conn.execute_batch("BEGIN TRANSACTION")?;
    {
        conn.execute("DELETE FROM temporal_coupling", [])?;
        let mut stmt = conn.prepare(
            "INSERT OR REPLACE INTO temporal_coupling
             (file_a, file_b, co_commits, total_a, total_b, confidence, lift)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;

        for r in &rules {
            stmt.execute(params![
                r.file_a,
                r.file_b,
                r.co_commits as i64,
                r.total_a as i64,
                r.total_b as i64,
                r.confidence,
                r.lift,
            ])?;
        }
    }
    conn.execute_batch("COMMIT")?;

    Ok(rules.len())
}

/// Query implicit co-change coupling warnings for active files.
pub fn query_coupling_warnings(conn: &Connection, active_files: &[String]) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT file_b, co_commits, total_a, confidence
         FROM temporal_coupling
         WHERE file_a = ?1 AND confidence >= 0.65 AND co_commits >= 3
         ORDER BY confidence DESC, co_commits DESC
         LIMIT 3",
    )?;

    for a in active_files {
        let rows = stmt.query_map([a], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as usize,
                r.get::<_, i64>(2)? as usize,
                r.get::<_, f64>(3)?,
            ))
        })?;

        for r in rows {
            let (file_b, co, total_a, conf) = r?;
            if !active_files.contains(&file_b) {
                warnings.push(format!(
                    "⚠️ **Implicit Co-Change Coupling:** `{a}` was modified alongside `{file_b}` in {:.0}% of historical commits ({}/{}), despite having no direct AST import.",
                    conf * 100.0, co, total_a
                ));
            }
        }
    }

    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Index;
    use std::fs;
    use tempfile::tempdir;

    fn run_git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .expect("run git command");
        assert!(status.success(), "git {:?} failed", args);
    }

    #[test]
    fn test_temporal_coupling_confidence_lift_and_mega_commit_filter() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        run_git(root, &["init"]);
        run_git(root, &["config", "user.email", "test@example.com"]);
        run_git(root, &["config", "user.name", "Tester"]);

        // Commit 1: file_a + file_b
        fs::write(root.join("file_a.rs"), "fn a1() {}").unwrap();
        fs::write(root.join("file_b.rs"), "fn b1() {}").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-m", "commit 1: a and b"]);

        // Commit 2: file_a + file_b
        fs::write(root.join("file_a.rs"), "fn a2() {}").unwrap();
        fs::write(root.join("file_b.rs"), "fn b2() {}").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-m", "commit 2: a and b"]);

        // Commit 3: file_a + file_b
        fs::write(root.join("file_a.rs"), "fn a3() {}").unwrap();
        fs::write(root.join("file_b.rs"), "fn b3() {}").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-m", "commit 3: a and b"]);

        // Commit 4: file_a alone
        fs::write(root.join("file_a.rs"), "fn a4() {}").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-m", "commit 4: only a"]);

        // Commit 5: unrelated file_c
        fs::write(root.join("file_c.rs"), "fn c() {}").unwrap();
        run_git(root, &["add", "."]);
        run_git(root, &["commit", "-m", "commit 5: only c"]);

        // Commit 6 (Mega commit > 30 files, should be filtered out)
        for i in 0..35 {
            fs::write(root.join(format!("mega_{i}.rs")), "fn m() {}").unwrap();
        }
        run_git(root, &["add", "."]);
        run_git(
            root,
            &["commit", "-m", "commit 6: mega commit with 35 files"],
        );

        // Mine history
        let couplings = mine_git_history(root, 50).unwrap();
        let rule_ab = couplings
            .iter()
            .find(|c| c.file_a == "file_a.rs" && c.file_b == "file_b.rs");
        assert!(
            rule_ab.is_some(),
            "Expected temporal coupling between file_a and file_b"
        );
        let rule = rule_ab.unwrap();
        assert_eq!(rule.co_commits, 3);
        assert_eq!(rule.total_a, 4);
        assert_eq!(rule.total_b, 3);
        assert!(
            (rule.confidence - 0.75).abs() < 1e-4,
            "Confidence should be 3/4 = 0.75, got {}",
            rule.confidence
        );
        assert!(rule.lift > 1.0, "Lift should be > 1.0, got {}", rule.lift);

        // Mega-commit files should not be present in couplings
        assert!(
            !couplings.iter().any(|c| c.file_a.starts_with("mega_")),
            "Mega commit files must be filtered out"
        );

        // Index through Index::refresh and verify database & cache
        let index = Index::open(root).unwrap();
        let stats = index.refresh().unwrap();
        assert!(stats.total_files > 0);

        let head = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let cached_head = index.store.cache_get("git_head_temporal").unwrap();
        assert_eq!(cached_head.as_deref(), Some(head.trim()));

        // Query warnings for file_a: file_b should be reported as implicit coupling
        let warnings =
            query_coupling_warnings(index.store.conn(), &["file_a.rs".to_string()]).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Implicit Co-Change Coupling"));
        assert!(warnings[0].contains(
            "`file_a.rs` was modified alongside `file_b.rs` in 75% of historical commits (3/4)"
        ));

        // If file_b is already active, warning is suppressed
        let warnings_both = query_coupling_warnings(
            index.store.conn(),
            &["file_a.rs".to_string(), "file_b.rs".to_string()],
        )
        .unwrap();
        assert!(warnings_both.is_empty());
    }
}
