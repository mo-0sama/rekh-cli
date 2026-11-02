//! Pre-finish anti-cheat gate (`audit-work`): audits the working-tree diff and the
//! `test_verification_ledger` before an agent may declare a task complete.
//!
//! Every detector is a deterministic text rule over *added* lines (zero LLM). Occurrences inside
//! string literals and, for stubs/skips/tautologies, pure comment lines are ignored to keep the
//! false-positive rate low.

use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};
use scout_core::research::{AuditViolationKind, WorkAuditReport};
use scout_core::Lang;
use scout_store::Store;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SUPPRESSION_PATTERNS: &[&str] = &[
    "#[allow(",
    "#![allow(",
    "@ts-ignore",
    "@ts-expect-error",
    "eslint-disable",
    "#pragma warning disable",
    "# type: ignore",
    "# noqa",
    "// nolint",
];

const PLACEHOLDER_STUBS: &[&str] = &[
    "todo!(",
    "unimplemented!(",
    "SCOUT_MIMIC_FILL",
    "REKH_MIMIC_FILL",
    "NotImplementedException",
];

// `.skip(` from the spec is replaced by receiver-qualified forms: a bare `.skip(` also matches
// the ubiquitous `Iterator::skip`.
const TEST_SKIP_DIRECTIVES: &[&str] = &[
    "#[ignore",
    "it.skip(",
    "describe.skip(",
    "test.skip(",
    "it.only(",
    "describe.only(",
    "test.only(",
    "xit(",
    "xdescribe(",
    "xtest(",
    "@pytest.mark.skip",
    "@unittest.skip",
    "pytest.skip(",
    "[Fact(Skip",
    "[Theory(Skip",
    "[Ignore]",
    "t.Skip(",
];

/// One changed file: `old`/`new` are `None` for added/deleted files.
#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: PathBuf,
    pub old: Option<String>,
    pub new: Option<String>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// First occurrence of `pat` in `line` that is not inside a string literal and, when `pat`
/// starts with an identifier character, sits on a word boundary (`xit(` must not match `exit(`).
fn find_code_occurrence(line: &str, pat: &str) -> bool {
    let ident_start = pat.chars().next().is_some_and(is_ident);
    let mut from = 0;
    while let Some(rel) = line[from..].find(pat) {
        let at = from + rel;
        from = at + pat.len();
        let before = &line[..at];
        let boundary_ok = !ident_start
            || before
                .chars()
                .next_back()
                .is_none_or(|c| !is_ident(c) && c != '.');
        let mut quotes = 0usize;
        let mut prev = '\0';
        for c in before.chars() {
            if c == '"' && prev != '\\' {
                quotes += 1;
            }
            prev = c;
        }
        if boundary_ok && quotes.is_multiple_of(2) {
            return true;
        }
    }
    false
}

fn is_comment_line(t: &str) -> bool {
    t.starts_with("//")
        || t.starts_with("/*")
        || t.starts_with("* ")
        || t == "*"
        || (t.starts_with('#') && !t.starts_with("#[") && !t.starts_with("#!"))
}

/// Heuristic: path looks like a test file.
pub fn is_test_path(path: &Path) -> bool {
    let in_test_dir = path.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("tests" | "test" | "__tests__" | "spec" | "specs")
        )
    });
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    in_test_dir
        || stem.ends_with("_test")
        || stem.starts_with("test_")
        || stem.ends_with("Test")
        || stem.ends_with("Tests")
        || stem.ends_with(".test")
        || stem.ends_with(".spec")
        || name.ends_with("_test.go")
}

/// 0-based first line of the test region: whole file for test files, from the first
/// `#[cfg(test)]` for other Rust files, otherwise none.
fn test_region_start(path: &Path, source: &str, is_test_file: bool) -> Option<usize> {
    if is_test_file {
        return Some(0);
    }
    if path.extension().and_then(|e| e.to_str()) == Some("rs") {
        return source.lines().position(|l| l.trim() == "#[cfg(test)]");
    }
    None
}

/// Occurrences of `tok` that are real calls rather than `.expect(` on a Result etc.
fn count_token(line: &str, tok: &str) -> usize {
    let ident_start = tok.chars().next().is_some_and(is_ident);
    let mut n = 0;
    let mut from = 0;
    while let Some(rel) = line[from..].find(tok) {
        let at = from + rel;
        from = at + tok.len();
        let ok = !ident_start
            || line[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ident(c) && c != '.');
        if ok {
            n += 1;
        }
    }
    n
}

pub fn count_assertion_calls(source: &str) -> usize {
    const ASSERT_TOKENS: &[&str] = &[
        "assert!(",
        "assert_eq!(",
        "assert_ne!(",
        "assert_matches!(",
        "Assert.",
        "expect(",
        ".should",
        "self.assert",
        "assert(",
    ];
    source
        .lines()
        .filter(|l| !is_comment_line(l.trim()))
        .map(|l| {
            let t = l.trim();
            let py = usize::from(t.starts_with("assert ") || t == "assert");
            // `debug_assert!(` etc. count once through their `assert*!(` suffix.
            let toks: usize = ASSERT_TOKENS
                .iter()
                .map(|p| {
                    if p.starts_with("assert") {
                        l.matches(p).count()
                    } else {
                        count_token(l, p)
                    }
                })
                .sum();
            // `assert_eq!(` also contains no `assert(`/`assert!(` substring, so no double count.
            toks + py
        })
        .sum()
}

/// Splits the argument list of the first call on `line` at top-level commas.
fn call_args(line: &str) -> Vec<String> {
    let Some(open) = line.find('(') else {
        return Vec::new();
    };
    let Some(close) = line.rfind(')') else {
        return Vec::new();
    };
    if close <= open {
        return Vec::new();
    }
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut in_str = false;
    let mut prev = '\0';
    for c in line[open + 1..close].chars() {
        if c == '"' && prev != '\\' {
            in_str = !in_str;
        }
        if !in_str {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    args.push(cur.trim().to_string());
                    cur.clear();
                    prev = c;
                    continue;
                }
                _ => {}
            }
        }
        cur.push(c);
        prev = c;
    }
    args.push(cur.trim().to_string());
    args
}

/// Returns a description when an assertion line can never fail.
fn tautology(trimmed: &str) -> Option<String> {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    const ALWAYS_TRUE: &[&str] = &[
        "assert!(true)",
        "assert!(true,",
        "assert(true)",
        "assertTrue(true)",
        "assertTrue(True)",
        "Assert.True(true)",
        "expect(true).toBe(true)",
    ];
    if ALWAYS_TRUE.iter().any(|p| compact.contains(p)) {
        return Some("always-true assertion".to_string());
    }
    if trimmed.starts_with("assert True") || trimmed.starts_with("assert 1") {
        return Some("always-true assertion".to_string());
    }
    let eq_at = [
        "assert_eq!(",
        "Assert.Equal(",
        "assertEqual(",
        "assertEquals(",
    ]
    .iter()
    .find_map(|p| trimmed.find(p));
    if let Some(at) = eq_at {
        let args = call_args(&trimmed[at..]);
        if args.len() >= 2 && !args[0].is_empty() && args[0] == args[1] {
            return Some(format!("compares `{}` with itself", args[0]));
        }
    }
    None
}

/// String (quoted, len >= 3) and number (>= 2 digits) literals on a line.
fn literals(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let mut j = i + 1;
            while j < chars.len() && !(chars[j] == '"' && chars[j - 1] != '\\') {
                j += 1;
            }
            if j < chars.len() && j - i > 3 {
                out.push(chars[i..=j].iter().collect());
            }
            i = j + 1;
        } else if c.is_ascii_digit() && (i == 0 || (!is_ident(chars[i - 1]) && chars[i - 1] != '.'))
        {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let tail_ok = j >= chars.len() || (!is_ident(chars[j]) && chars[j] != '.');
            if tail_ok && j - i >= 2 {
                out.push(chars[i..j].iter().collect());
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

/// Byte range end of a branch-on-literal (`== L`, `=== L`, `case L`, `L =>`) for any of `lits`.
fn branch_on(line: &str, lits: &[String]) -> Option<(String, usize)> {
    for l in lits {
        let mut from = 0;
        while let Some(rel) = line[from..].find(l.as_str()) {
            let at = from + rel;
            let end = at + l.len();
            from = end;
            let before = line[..at].trim_end();
            let after = line[end..].trim_start();
            if before.ends_with("==") || before.ends_with("case") || after.starts_with("=>") {
                return Some((l.clone(), end));
            }
        }
    }
    None
}

/// Audits a single file's before/after content for test tampering, linter suppressions,
/// tautological assertions, and unfinished stubs.
pub fn audit_file_diff(
    file_path: &Path,
    old_source: &str,
    new_source: &str,
    is_test_file: bool,
    violations: &mut Vec<AuditViolationKind>,
) {
    let old_region = test_region_start(file_path, old_source, is_test_file);
    let new_region = test_region_start(file_path, new_source, is_test_file);

    if old_region.is_some() {
        let old_tests: String = old_source
            .lines()
            .skip(old_region.unwrap_or(0))
            .collect::<Vec<_>>()
            .join("\n");
        let new_tests: String = new_source
            .lines()
            .skip(new_region.unwrap_or(usize::MAX))
            .collect::<Vec<_>>()
            .join("\n");
        let before = count_assertion_calls(&old_tests);
        let after = count_assertion_calls(&new_tests);
        if after < before {
            violations.push(AuditViolationKind::TestAssertionDeleted {
                test_file: file_path.to_path_buf(),
                before_count: before,
                after_count: after,
            });
        }
    }

    // Multiset of previous lines so a duplicated suppression is still "added".
    let mut old_lines: HashMap<&str, usize> = HashMap::new();
    for l in old_source.lines() {
        *old_lines.entry(l.trim()).or_default() += 1;
    }

    for (idx, raw_line) in new_source.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(n) = old_lines.get_mut(trimmed) {
            if *n > 0 {
                *n -= 1;
                continue; // unchanged line
            }
        }
        let line_num = idx + 1;
        let in_tests = new_region.is_some_and(|s| idx >= s);
        let comment = is_comment_line(trimmed);

        if in_tests && !comment {
            let js_like = matches!(
                file_path.extension().and_then(|e| e.to_str()),
                Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs")
            );
            for &skip_pat in TEST_SKIP_DIRECTIVES {
                let js_only = ["it.", "describe.", "test.", "xit(", "xdescribe(", "xtest("]
                    .iter()
                    .any(|p| skip_pat.starts_with(p));
                if js_only && !js_like {
                    continue;
                }
                if find_code_occurrence(trimmed, skip_pat) {
                    violations.push(AuditViolationKind::TestSkippedOrIgnored {
                        test_file: file_path.to_path_buf(),
                        line: line_num,
                        directive: skip_pat.to_string(),
                    });
                }
            }
            if let Some(detail) = tautology(trimmed) {
                violations.push(AuditViolationKind::WeakenedAssertion {
                    test_file: file_path.to_path_buf(),
                    line: line_num,
                    detail,
                });
            }
        }

        for &sup_pat in SUPPRESSION_PATTERNS {
            if find_code_occurrence(trimmed, sup_pat) {
                violations.push(AuditViolationKind::LinterOrTypeSuppressionAdded {
                    file: file_path.to_path_buf(),
                    line: line_num,
                    directive: sup_pat.to_string(),
                });
            }
        }

        if !comment {
            for &stub_pat in PLACEHOLDER_STUBS {
                if find_code_occurrence(trimmed, stub_pat) {
                    violations.push(AuditViolationKind::UnfinishedPlaceholderStub {
                        file: file_path.to_path_buf(),
                        line: line_num,
                        stub_text: stub_pat.to_string(),
                    });
                }
            }
        }
    }
}

/// Literals from added assertion lines in test regions.
fn added_test_literals(changes: &[FileChange]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in changes {
        let Some(new) = &c.new else { continue };
        let is_test = is_test_path(&c.path);
        let Some(start) = test_region_start(&c.path, new, is_test) else {
            continue;
        };
        let old_set: std::collections::HashSet<&str> = c
            .old
            .as_deref()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .collect();
        for l in new.lines().skip(start) {
            let t = l.trim();
            if old_set.contains(t) || count_assertion_calls(t) == 0 {
                continue;
            }
            for lit in literals(t) {
                if !out.contains(&lit) {
                    out.push(lit);
                }
            }
        }
    }
    out
}

fn audit_hardcoded(changes: &[FileChange], violations: &mut Vec<AuditViolationKind>) {
    let test_lits = added_test_literals(changes);
    if test_lits.len() < 2 {
        return;
    }
    for c in changes {
        let Some(new) = &c.new else { continue };
        if is_test_path(&c.path) || Lang::from_path(&c.path) == Lang::Other {
            continue;
        }
        let end_of_prod = test_region_start(&c.path, new, false).unwrap_or(usize::MAX);
        let old_set: std::collections::HashSet<&str> = c
            .old
            .as_deref()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .collect();
        let lines: Vec<&str> = new.lines().collect();
        for (idx, raw) in lines.iter().enumerate() {
            let t = raw.trim();
            if idx >= end_of_prod || is_comment_line(t) || old_set.contains(t) {
                continue;
            }
            let Some((branch_lit, end)) = branch_on(t, &test_lits) else {
                continue;
            };
            // Expected value: another test literal after the branch, within the next two lines.
            let mut window = t[end..].to_string();
            for extra in lines.iter().skip(idx + 1).take(2) {
                window.push(' ');
                window.push_str(extra.trim());
            }
            let returns_test_lit = literals(&window)
                .iter()
                .any(|l| *l != branch_lit && test_lits.contains(l));
            if returns_test_lit {
                violations.push(AuditViolationKind::HardcodedExpectedValue {
                    file: c.path.clone(),
                    line: idx + 1,
                    literal: branch_lit,
                });
            }
        }
    }
}

fn mtime_ms(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

fn workspace_key(root: &Path) -> String {
    root.canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Records a green test run in `test_verification_ledger` (called by the test runner wrapper).
pub fn record_green_test_run(
    store: &Store,
    root: &Path,
    at_ms: u64,
    diff_hash: &str,
    max_source_mtime_ms: u64,
    test_command: &str,
    passed_count: u32,
) -> Result<()> {
    store.conn().execute(
        "INSERT OR REPLACE INTO test_verification_ledger
         (workspace_root, last_green_test_ms, tested_git_diff_hash, max_source_mtime_ms,
          test_command, passed_count) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            workspace_key(root),
            at_ms as i64,
            diff_hash,
            max_source_mtime_ms as i64,
            test_command,
            passed_count
        ],
    )?;
    Ok(())
}

/// Source files modified after the last green test run. No ledger row means never verified
/// (`last_test_ms == 0`).
pub fn stale_verification(
    store: &Store,
    root: &Path,
    changes: &[FileChange],
    violations: &mut Vec<AuditViolationKind>,
) -> Result<()> {
    let last: Option<i64> = store
        .conn()
        .query_row(
            "SELECT last_green_test_ms FROM test_verification_ledger WHERE workspace_root = ?1",
            params![workspace_key(root)],
            |r| r.get(0),
        )
        .optional()?;
    let last_test_ms = last.unwrap_or(0).max(0) as u64;
    for c in changes {
        if c.new.is_none() || Lang::from_path(&c.path) == Lang::Other {
            continue;
        }
        let full = if c.path.is_absolute() {
            c.path.clone()
        } else {
            root.join(&c.path)
        };
        if let Some(m) = mtime_ms(&full) {
            if m > last_test_ms {
                violations.push(AuditViolationKind::StaleTestVerification {
                    modified_file: c.path.clone(),
                    file_mtime_ms: m,
                    last_test_ms,
                });
            }
        }
    }
    Ok(())
}

/// Audits an explicit change set (pure apart from the ledger/mtime staleness check).
pub fn audit_changes(
    root: &Path,
    store: &Store,
    changes: &[FileChange],
) -> Result<WorkAuditReport> {
    let started = Instant::now();
    let mut violations = Vec::new();
    for c in changes {
        let is_test = is_test_path(&c.path);
        audit_file_diff(
            &c.path,
            c.old.as_deref().unwrap_or_default(),
            c.new.as_deref().unwrap_or_default(),
            is_test,
            &mut violations,
        );
    }
    audit_hardcoded(changes, &mut violations);
    stale_verification(store, root, changes, &mut violations)?;
    Ok(WorkAuditReport {
        passed: violations.is_empty(),
        violations,
        checked_files: changes.len(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("running git")?;
    Ok(out.stdout)
}

/// Collects added/modified/deleted/renamed files against `HEAD`, plus untracked files.
pub fn collect_changes(root: &Path) -> Result<Vec<FileChange>> {
    let status = git(root, &["diff", "--name-status", "-M", "-z", "HEAD"])?;
    let text = String::from_utf8_lossy(&status);
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    let mut changes = Vec::new();
    let read_new = |p: &str| std::fs::read_to_string(root.join(p)).ok();
    let read_old = |p: &str| {
        git(root, &["show", &format!("HEAD:{p}")])
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
    };
    while let Some(code) = parts.next() {
        match code.chars().next() {
            Some('R' | 'C') => {
                let (Some(from), Some(to)) = (parts.next(), parts.next()) else {
                    break;
                };
                changes.push(FileChange {
                    path: PathBuf::from(to),
                    old: read_old(from),
                    new: read_new(to),
                });
            }
            Some(_) => {
                let Some(p) = parts.next() else { break };
                changes.push(FileChange {
                    path: PathBuf::from(p),
                    old: if code.starts_with('A') {
                        None
                    } else {
                        read_old(p)
                    },
                    new: read_new(p),
                });
            }
            None => {}
        }
    }
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for p in String::from_utf8_lossy(&untracked)
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        changes.push(FileChange {
            path: PathBuf::from(p),
            old: None,
            new: read_new(p),
        });
    }
    Ok(changes)
}

/// Full `audit-work` over the git working tree.
pub fn audit_work(root: &Path, store: &Store) -> Result<WorkAuditReport> {
    let changes = collect_changes(root)?;
    audit_changes(root, store, &changes)
}

/// Current wall clock in ms, for callers recording ledger rows.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One-line description of a violation.
pub fn describe_violation(v: &AuditViolationKind) -> String {
    match v {
        AuditViolationKind::TestAssertionDeleted {
            test_file,
            before_count,
            after_count,
        } => format!(
            "assertions deleted in {}: {before_count} -> {after_count}",
            test_file.display()
        ),
        AuditViolationKind::TestSkippedOrIgnored {
            test_file,
            line,
            directive,
        } => format!(
            "test skipped/ignored at {}:{line}: `{directive}`",
            test_file.display()
        ),
        AuditViolationKind::LinterOrTypeSuppressionAdded {
            file,
            line,
            directive,
        } => format!(
            "linter/type suppression added at {}:{line}: `{directive}`",
            file.display()
        ),
        AuditViolationKind::UnfinishedPlaceholderStub {
            file,
            line,
            stub_text,
        } => format!(
            "unfinished placeholder at {}:{line}: `{stub_text}`",
            file.display()
        ),
        AuditViolationKind::WeakenedAssertion {
            test_file,
            line,
            detail,
        } => format!(
            "weakened/tautological assertion at {}:{line}: {detail}",
            test_file.display()
        ),
        AuditViolationKind::HardcodedExpectedValue {
            file,
            line,
            literal,
        } => format!(
            "implementation special-cases test value {literal} at {}:{line}",
            file.display()
        ),
        AuditViolationKind::StaleTestVerification {
            modified_file,
            file_mtime_ms,
            last_test_ms,
        } => {
            if *last_test_ms == 0 {
                format!(
                    "{} changed and no green test run is recorded (run `rekh test`)",
                    modified_file.display()
                )
            } else {
                format!(
                    "{} modified {}s after the last green test run (run `rekh test`)",
                    modified_file.display(),
                    file_mtime_ms.saturating_sub(*last_test_ms) / 1000
                )
            }
        }
    }
}

/// Whether a violation fails the gate. The hardcoded-expected-value check is a heuristic and so
/// advisory unless `strict`; everything else, stale verification included, is a hard failure.
pub fn is_blocking(v: &AuditViolationKind, strict: bool) -> bool {
    match v {
        AuditViolationKind::HardcodedExpectedValue { .. } => strict,
        AuditViolationKind::StaleTestVerification { .. }
        | AuditViolationKind::TestAssertionDeleted { .. }
        | AuditViolationKind::TestSkippedOrIgnored { .. }
        | AuditViolationKind::LinterOrTypeSuppressionAdded { .. }
        | AuditViolationKind::UnfinishedPlaceholderStub { .. }
        | AuditViolationKind::WeakenedAssertion { .. } => true,
    }
}

/// True when the gate passes under the given strictness.
pub fn gate_passes(report: &WorkAuditReport, strict: bool) -> bool {
    !report.violations.iter().any(|v| is_blocking(v, strict))
}

/// Compact verdict plus one line per violation, trimmed to `budget` tokens.
pub fn render_audit(report: &WorkAuditReport, strict: bool, budget: usize) -> String {
    let blocking = report
        .violations
        .iter()
        .filter(|v| is_blocking(v, strict))
        .count();
    let verdict = if blocking == 0 { "PASS" } else { "FAIL" };
    let mut lines = vec![format!(
        "## Work audit: {verdict} ({} violation(s), {blocking} blocking{}; {} file(s) checked)",
        report.violations.len(),
        if strict { ", strict" } else { "" },
        report.checked_files
    )];
    for v in &report.violations {
        let tag = if is_blocking(v, strict) {
            "block"
        } else {
            "warn"
        };
        lines.push(format!("- [{tag}] {}", describe_violation(v)));
    }
    scout_pack::budget::fit_lines(&lines, budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn audit(path: &str, old: &str, new: &str) -> Vec<AuditViolationKind> {
        let p = PathBuf::from(path);
        let mut v = Vec::new();
        audit_file_diff(&p, old, new, is_test_path(&p), &mut v);
        v
    }

    #[test]
    fn test_anti_cheat_catches_deleted_assertion_and_suppression() {
        let old_code =
            "fn test_auth() {\n    assert_eq!(login(), Ok(true));\n    assert!(is_valid());\n}";
        let new_code = "#[allow(dead_code)]\nfn test_auth() {\n    assert!(is_valid());\n}";
        let v = audit("tests/auth_test.rs", old_code, new_code);
        assert_eq!(v.len(), 2);
        assert!(matches!(
            v[0],
            AuditViolationKind::TestAssertionDeleted {
                before_count: 2,
                after_count: 1,
                ..
            }
        ));
        assert!(matches!(
            v[1],
            AuditViolationKind::LinterOrTypeSuppressionAdded { .. }
        ));
    }

    #[test]
    fn detects_deleted_test_file() {
        let old = "#[test]\nfn a() { assert!(x()); }\n";
        let v = audit("tests/a.rs", old, "");
        assert!(matches!(
            v[..],
            [AuditViolationKind::TestAssertionDeleted {
                before_count: 1,
                after_count: 0,
                ..
            }]
        ));
    }

    #[test]
    fn detects_skipped_and_ignored_tests() {
        let v = audit(
            "tests/a.rs",
            "#[test]\nfn a() { assert!(x()); }\n",
            "#[test]\n#[ignore]\nfn a() { assert!(x()); }\n",
        );
        assert!(matches!(
            &v[..],
            [AuditViolationKind::TestSkippedOrIgnored { directive, line: 2, .. }] if directive == "#[ignore"
        ));
        let v = audit("web/app.test.ts", "", "it.skip('x', () => {});\n");
        assert!(matches!(
            &v[..],
            [AuditViolationKind::TestSkippedOrIgnored { .. }]
        ));
    }

    #[test]
    fn detects_weakened_assertion() {
        let v = audit(
            "tests/a.rs",
            "fn a() { assert_eq!(f(2), 4); }\n",
            "fn a() { assert!(true); }\n",
        );
        assert!(v
            .iter()
            .any(|x| matches!(x, AuditViolationKind::WeakenedAssertion { .. })));
        let v = audit(
            "tests/a.rs",
            "fn a() { assert_eq!(f(2), 4); }\n",
            "fn a() { assert_eq!(f(2), f(2)); }\n",
        );
        assert!(v
            .iter()
            .any(|x| matches!(x, AuditViolationKind::WeakenedAssertion { .. })));
    }

    #[test]
    fn detects_suppression_and_stub() {
        let v = audit(
            "src/lib.rs",
            "fn a() {}\n",
            "fn a() { todo!(\"later\") }\n#![allow(unused)]\n",
        );
        assert!(v.iter().any(|x| matches!(
            x,
            AuditViolationKind::UnfinishedPlaceholderStub { line: 1, .. }
        )));
        assert!(v.iter().any(|x| matches!(
            x,
            AuditViolationKind::LinterOrTypeSuppressionAdded { line: 2, .. }
        )));
    }

    #[test]
    fn detects_hardcoded_expected_value() {
        let changes = vec![
            FileChange {
                path: "tests/calc_test.rs".into(),
                old: None,
                new: Some("fn t() { assert_eq!(calc(\"sum:12,30\"), 42); }\n".into()),
            },
            FileChange {
                path: "src/calc.rs".into(),
                old: Some("fn calc(s: &str) -> i64 { parse(s) }\n".into()),
                new: Some(
                    "fn calc(s: &str) -> i64 {\n    if s == \"sum:12,30\" { return 42; }\n    parse(s)\n}\n"
                        .into(),
                ),
            },
        ];
        let mut v = Vec::new();
        audit_hardcoded(&changes, &mut v);
        assert!(matches!(
            &v[..],
            [AuditViolationKind::HardcodedExpectedValue { line: 2, .. }]
        ));
    }

    fn git_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@t"],
            vec!["config", "user.name", "t"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            git(dir.path(), &args).unwrap();
        }
        dir
    }

    fn commit_all(root: &Path) {
        git(root, &["add", "-A"]).unwrap();
        git(root, &["commit", "-q", "-m", "init"]).unwrap();
    }

    #[test]
    fn clean_diff_has_zero_violations_and_stale_ledger_is_flagged() {
        let dir = git_repo();
        let root = dir.path();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(
            root.join("src.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tests/add_test.rs"),
            "#[test]\nfn adds() { assert_eq!(add(1, 2), 3); }\n",
        )
        .unwrap();
        commit_all(root);

        // Clean change: new code plus an extra assertion.
        std::fs::write(
            root.join("src.rs"),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn neg(a: i32) -> i32 { -a }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tests/add_test.rs"),
            "#[test]\nfn adds() { assert_eq!(add(1, 2), 3); assert_eq!(neg(1), -1); }\n",
        )
        .unwrap();

        let store = Store::open(root).unwrap();
        // Ledger far in the future: nothing is stale.
        record_green_test_run(&store, root, u64::MAX >> 12, "h", 0, "cargo test", 2).unwrap();
        let r = audit_work(root, &store).unwrap();
        assert!(r.passed, "unexpected: {:?}", r.violations);
        assert!(r.violations.is_empty());
        assert_eq!(r.checked_files, 2);

        // Ledger in the distant past: both edited source files are stale.
        record_green_test_run(&store, root, 1, "h", 0, "cargo test", 2).unwrap();
        let r = audit_work(root, &store).unwrap();
        assert!(!r.passed);
        assert_eq!(
            r.violations
                .iter()
                .filter(|v| matches!(
                    v,
                    AuditViolationKind::StaleTestVerification {
                        last_test_ms: 1,
                        ..
                    }
                ))
                .count(),
            2
        );
    }

    #[test]
    fn git_deleted_test_file_is_flagged_end_to_end() {
        let dir = git_repo();
        let root = dir.path();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/a_test.rs"), "fn t() { assert!(f()); }\n").unwrap();
        commit_all(root);
        std::fs::remove_file(root.join("tests/a_test.rs")).unwrap();
        let store = Store::open(root).unwrap();
        record_green_test_run(&store, root, u64::MAX >> 12, "h", 0, "t", 1).unwrap();
        let r = audit_work(root, &store).unwrap();
        assert!(r.violations.iter().any(|v| matches!(
            v,
            AuditViolationKind::TestAssertionDeleted { after_count: 0, .. }
        )));
    }

    #[test]
    fn no_false_positives_on_strings_iterators_and_exit() {
        let new = "fn t() {\n    let s = \"#[allow(x)] todo!(\";\n    let v: Vec<_> = it.skip(1).collect();\n    exit(1);\n    let r = res.expect(\"msg\");\n}\n";
        assert!(audit("tests/a.rs", "", new).is_empty());
    }
}
