//! `scout changes`: git changes with the noise removed before an LLM sees them.
//!
//! Lockfile churn becomes a version list, generated and vendored files become one count line,
//! reformatted files are named once, moved symbols are not reported as a delete plus an add,
//! and the rest is ranked by how much could break (signature changes, caller counts).

use crate::lock;
use anyhow::{anyhow, Context, Result};
use scout_core::Lang;
use scout_pack::tokens::count;
use scout_store::Store;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

pub struct ChangesOptions<'a> {
    /// Compare the working tree against this revision (default `HEAD`, which also lists
    /// untracked files).
    pub rev: Option<&'a str>,
    pub budget: usize,
}

#[derive(Debug, Serialize)]
pub struct Changes {
    pub text: String,
    pub tokens: usize,
    /// Tokens in the plain `git diff` for the same change.
    pub raw_tokens: usize,
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
    pub handle: Option<String>,
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .current_dir(root)
        .output()
        .context("failed to run git")?;
    if !out.status.success() {
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Debug, Clone)]
struct Entry {
    status: char,
    path: String,
    add: usize,
    del: usize,
    binary: bool,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_generated(path: &str) -> bool {
    let p = format!("/{path}");
    [
        "/vendor/",
        "/node_modules/",
        "/dist/",
        "/build/",
        "/target/",
        "/generated/",
        "/__snapshots__/",
    ]
    .iter()
    .any(|d| p.contains(d))
        || [
            ".min.js",
            ".min.css",
            ".pb.go",
            "_pb2.py",
            ".generated.",
            ".snap",
            ".map",
        ]
        .iter()
        .any(|e| path.contains(e))
}

fn is_test(path: &str) -> bool {
    let p = format!("/{path}");
    let n = file_name(path);
    p.contains("/tests/")
        || p.contains("/test/")
        || p.contains("/__tests__/")
        || n.starts_with("test_")
        || ["_test.", ".test.", ".spec.", "_spec."]
            .iter()
            .any(|m| n.contains(m))
}

fn is_doc(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("md" | "markdown" | "rst" | "txt")
    )
}

fn is_manifest(path: &str) -> bool {
    matches!(
        file_name(path),
        "Cargo.toml"
            | "package.json"
            | "pyproject.toml"
            | "go.mod"
            | "Gemfile"
            | "composer.json"
            | "requirements.txt"
    )
}

fn is_data_path(p: &str) -> Option<&'static str> {
    let path = Path::new(p);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "json" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        _ => None,
    }
}

fn show(root: &Path, rev: &str, path: &str) -> String {
    git(root, &["show", &format!("{rev}:{path}")]).unwrap_or_default()
}

fn lock_diff_lines(name: &str, old: &str, new: &str) -> Vec<String> {
    let (Some(a), Some(b)) = (
        lock::packages(name, old).or(Some(Default::default())),
        lock::packages(name, new),
    ) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut changed = Vec::new();
    let join =
        |s: &std::collections::BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(",");
    for (n, nv) in &b {
        match a.get(n) {
            None => lines.push(format!("+ {n} {}", join(nv))),
            Some(ov) if ov != nv => changed.push(format!("{n} {} → {}", join(ov), join(nv))),
            _ => {}
        }
    }
    for (n, ov) in &a {
        if !b.contains_key(n) {
            lines.push(format!("- {n} {}", join(ov)));
        }
    }
    changed.extend(lines);
    changed
}

fn scope_of(paths: &[&str]) -> Option<String> {
    let first = |p: &str| -> Option<String> {
        let mut parts = p.split('/');
        let top = parts.next()?;
        parts.next()?; // a file at the repository root has no scope
        if matches!(top, "crates" | "packages" | "apps" | "libs" | "services") {
            return parts_nth(p, 1);
        }
        Some(top.to_string())
    };
    // Root-level files (lockfiles, manifests) do not veto a scope.
    let scopes: std::collections::BTreeSet<Option<String>> = paths
        .iter()
        .filter(|p| p.contains('/'))
        .map(|p| first(p))
        .collect();
    if scopes.len() == 1 {
        scopes.into_iter().next().flatten()
    } else {
        None
    }
}

fn parts_nth(p: &str, n: usize) -> Option<String> {
    p.split('/').nth(n).map(str::to_string)
}

pub fn changes(root: &Path, store: Option<&Store>, opts: &ChangesOptions) -> Result<Changes> {
    let rev = opts.rev.unwrap_or("HEAD");
    if rev.starts_with('-') {
        return Err(anyhow!("invalid revision: {rev}"));
    }
    let status = git(root, &["diff", "--no-renames", "--name-status", rev, "--"])?;
    let numstat = git(root, &["diff", "--no-renames", "--numstat", rev, "--"])?;
    let raw_tokens = count(&git(root, &["diff", rev, "--"]).unwrap_or_default());

    let mut stats: BTreeMap<String, (usize, usize, bool)> = BTreeMap::new();
    for l in numstat.lines() {
        let mut p = l.splitn(3, '\t');
        if let (Some(a), Some(d), Some(path)) = (p.next(), p.next(), p.next()) {
            let binary = a == "-";
            stats.insert(
                path.to_string(),
                (a.parse().unwrap_or(0), d.parse().unwrap_or(0), binary),
            );
        }
    }
    let mut entries: Vec<Entry> = Vec::new();
    for l in status.lines() {
        let mut p = l.splitn(2, '\t');
        if let (Some(s), Some(path)) = (p.next(), p.next()) {
            let (add, del, binary) = stats.get(path).copied().unwrap_or((0, 0, false));
            entries.push(Entry {
                status: s.chars().next().unwrap_or('M'),
                path: path.to_string(),
                add,
                del,
                binary,
            });
        }
    }
    let mut untracked: Vec<String> = Vec::new();
    if opts.rev.is_none() {
        for path in git(root, &["ls-files", "--others", "--exclude-standard"])?.lines() {
            let bytes = std::fs::read(root.join(path)).unwrap_or_default();
            let binary = bytes[..bytes.len().min(8192)].contains(&0);
            let add = if binary {
                0
            } else {
                bytes.iter().filter(|b| **b == b'\n').count()
                    + usize::from(!bytes.ends_with(b"\n") && !bytes.is_empty())
            };
            entries.push(Entry {
                status: 'A',
                path: path.to_string(),
                add,
                del: 0,
                binary,
            });
            untracked.push(path.to_string());
        }
    }

    let (mut additions, mut deletions) = (0, 0);
    entries.iter().for_each(|e| {
        additions += e.add;
        deletions += e.del;
    });

    // File classes.
    let mut locks: Vec<(&Entry, Vec<String>)> = Vec::new();
    let mut generated: Vec<&Entry> = Vec::new();
    let mut binaries: Vec<&Entry> = Vec::new();
    for e in &entries {
        if e.binary {
            binaries.push(e);
        } else if lock::is_lockfile(file_name(&e.path)) {
            let old = if e.status == 'A' {
                String::new()
            } else {
                show(root, rev, &e.path)
            };
            let new = if e.status == 'D' {
                String::new()
            } else {
                std::fs::read_to_string(root.join(&e.path)).unwrap_or_default()
            };
            locks.push((e, lock_diff_lines(file_name(&e.path), &old, &new)));
        } else if is_generated(&e.path) {
            generated.push(e);
        }
    }
    let noise = |p: &str| is_generated(p) || lock::is_lockfile(file_name(p));
    let conn = store.map(|s| s.conn());
    let mut summary = scout_code::compute_symbol_diff_with(root, opts.rev, conn, &noise)?;
    for path in &untracked {
        let lang = Lang::from_path(Path::new(path));
        if lang == Lang::Other || noise(path) {
            continue;
        }
        let content = std::fs::read_to_string(root.join(path)).unwrap_or_default();
        if let Ok(a) = scout_code::extract_symbols(path, &content, lang) {
            for s in a.symbols {
                summary.added.push(scout_code::SymbolDiffItem {
                    name: s.name,
                    kind: s.kind,
                    path: path.clone(),
                    line: s.line_start,
                    signature: s.signature,
                    callers: 0,
                    sig_changed: false,
                });
            }
        }
    }

    // Rank modified symbols: signature changes first, then by caller count; tests last.
    let mut risky: Vec<&scout_code::SymbolDiffItem> = summary
        .modified
        .iter()
        .filter(|m| !is_test(&m.path))
        .collect();
    risky.sort_by(|a, b| {
        (b.sig_changed, b.callers, &a.path).cmp(&(a.sig_changed, a.callers, &b.path))
    });
    let test_files: Vec<&Entry> = entries
        .iter()
        .filter(|e| is_test(&e.path) && !e.binary && !noise(&e.path))
        .collect();
    let other_files: Vec<&Entry> = entries
        .iter()
        .filter(|e| {
            !e.binary
                && !noise(&e.path)
                && !is_test(&e.path)
                && Lang::from_path(Path::new(&e.path)) == Lang::Other
        })
        .collect();

    let (data_files, non_data_other): (Vec<&Entry>, Vec<&Entry>) = other_files
        .into_iter()
        .partition(|e| is_data_path(&e.path).is_some() && !lock::is_lockfile(file_name(&e.path)));

    let mut data_lines = Vec::new();
    for e in data_files {
        let old = show(root, rev, &e.path);
        let new = if e.status == 'D' {
            String::new()
        } else {
            std::fs::read_to_string(root.join(&e.path)).unwrap_or_default()
        };
        let ext = is_data_path(&e.path);
        let parsed_old = scout_data::parse_with_hint(&old, ext);
        let parsed_new = scout_data::parse_with_hint(&new, ext);
        if let (Some(a), Some(b)) = (parsed_old, parsed_new) {
            let diff = scout_data::diff_values(&a.value, &b.value, 80);
            if !diff.changes.is_empty() {
                let preview = diff
                    .changes
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = if diff.changes.len() > 3 {
                    format!(" (+{} more)", diff.changes.len() - 3)
                } else {
                    String::new()
                };
                data_lines.push(format!("{} {} [{preview}{more}]", e.status, e.path));
                continue;
            }
        }
        data_lines.push(format!("{} {} +{} −{}", e.status, e.path, e.add, e.del));
    }

    // Rendering with one running token budget.
    let mut out: Vec<String> = Vec::new();
    let mut used = 0usize;
    let head = format!(
        "changes vs {rev}: {} files, +{additions} −{deletions} (plain diff: {raw_tokens} tokens)",
        entries.len()
    );
    used += count(&head);
    out.push(head);
    let draft = commit_draft(&entries, &summary, &locks, &test_files);
    let reserve = count(&draft) + 12;
    let mut omitted = 0usize;
    let section = |title: &str,
                   lines: Vec<String>,
                   out: &mut Vec<String>,
                   used: &mut usize,
                   omitted: &mut usize| {
        if lines.is_empty() {
            return;
        }
        out.push(format!("{title}:"));
        *used += count(title) + 1;
        let total = lines.len();
        let mut shown = 0;
        for l in lines {
            let cost = count(&l) + 1;
            if *used + cost + reserve > opts.budget && shown > 0 {
                break;
            }
            *used += cost;
            out.push(format!("  {l}"));
            shown += 1;
        }
        if shown < total {
            out.push(format!("  … +{} more", total - shown));
            *omitted += total - shown;
        }
    };
    let callers = |n: usize| {
        if n == 1 {
            "1 caller".to_string()
        } else {
            format!("{n} callers")
        }
    };
    section(
        "risky (modified)",
        risky
            .iter()
            .map(|m| {
                format!(
                    "{}:{} {} ({}){} · {}",
                    m.path,
                    m.line,
                    m.name,
                    m.kind,
                    if m.sig_changed {
                        " signature changed"
                    } else {
                        ""
                    },
                    callers(m.callers)
                )
            })
            .collect(),
        &mut out,
        &mut used,
        &mut omitted,
    );
    let sym_line =
        |s: &scout_code::SymbolDiffItem| format!("{}:{} {} ({})", s.path, s.line, s.name, s.kind);
    let nontest_added: Vec<String> = summary
        .added
        .iter()
        .filter(|s| !is_test(&s.path))
        .map(sym_line)
        .collect();
    section("added", nontest_added, &mut out, &mut used, &mut omitted);
    section(
        "removed",
        summary
            .removed
            .iter()
            .filter(|s| !is_test(&s.path))
            .map(sym_line)
            .collect(),
        &mut out,
        &mut used,
        &mut omitted,
    );
    section(
        "moved (not a real delete + add)",
        summary
            .moved
            .iter()
            .map(|m| match &m.renamed_from {
                Some(o) => format!("{o} → {}: {} → {}", m.name, m.from_path, m.to_path),
                None => format!("{}: {} → {}", m.name, m.from_path, m.to_path),
            })
            .collect(),
        &mut out,
        &mut used,
        &mut omitted,
    );
    for (e, lines) in &locks {
        let title = format!(
            "lockfile {} ({} {:+}/−{})",
            e.path, e.status, e.add as i64, e.del
        );
        let mut body = lines.clone();
        if body.is_empty() {
            body.push("no package changes".to_string());
        }
        section(&title, body, &mut out, &mut used, &mut omitted);
    }
    if !data_lines.is_empty() {
        section(
            "data files (structural diff)",
            data_lines,
            &mut out,
            &mut used,
            &mut omitted,
        );
    }
    section(
        "other files",
        non_data_other
            .iter()
            .map(|e| format!("{} {} +{} −{}", e.status, e.path, e.add, e.del))
            .collect(),
        &mut out,
        &mut used,
        &mut omitted,
    );
    let test_symbols = summary
        .added
        .iter()
        .chain(&summary.modified)
        .filter(|s| is_test(&s.path))
        .count();
    section(
        "tests",
        test_files
            .iter()
            .map(|e| format!("{} {} +{} −{}", e.status, e.path, e.add, e.del))
            .chain(
                (test_symbols > 0)
                    .then(|| format!("{test_symbols} test symbol(s) added or modified")),
            )
            .collect(),
        &mut out,
        &mut used,
        &mut omitted,
    );
    if !summary.format_only_files.is_empty() {
        let f = &summary.format_only_files;
        let list = f.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        let more = if f.len() > 6 {
            format!(", … +{}", f.len() - 6)
        } else {
            String::new()
        };
        out.push(format!("formatting only ({}): {list}{more}", f.len()));
    }
    if !generated.is_empty() {
        let (a, d) = generated
            .iter()
            .fold((0, 0), |(a, d), e| (a + e.add, d + e.del));
        out.push(format!(
            "generated/vendored (hidden): {} files, +{a} −{d}",
            generated.len()
        ));
    }
    if !binaries.is_empty() {
        let list = binaries
            .iter()
            .take(5)
            .map(|e| e.path.clone())
            .collect::<Vec<_>>()
            .join(", ");
        out.push(format!("binary ({}): {list}", binaries.len()));
    }
    out.push(draft);

    let mut handle = None;
    if omitted > 0 {
        if let Some(s) = store {
            let full = serde_json::json!({ "summary": summary, "files": entries.iter().map(|e| (&e.path, e.add, e.del)).collect::<Vec<_>>() });
            if let Ok(h) = s.put("changes", rev, full.to_string().as_bytes()) {
                out.push(format!("[full report: {h}]"));
                handle = Some(h);
            }
        }
    }
    let text = out.join("\n");
    Ok(Changes {
        tokens: count(&text),
        text,
        raw_tokens,
        files: entries.len(),
        additions,
        deletions,
        handle,
    })
}

/// A conventional-commit style subject built only from the change shape. A draft, not a summary.
fn commit_draft(
    entries: &[Entry],
    summary: &scout_code::DiffSummary,
    locks: &[(&Entry, Vec<String>)],
    test_files: &[&Entry],
) -> String {
    let real: Vec<&Entry> = entries.iter().filter(|e| !is_generated(&e.path)).collect();
    if real.is_empty() {
        return "draft: chore: update generated files".to_string();
    }
    let only = |f: &dyn Fn(&Entry) -> bool| real.iter().all(|e| f(e));
    let paths: Vec<&str> = real.iter().map(|e| e.path.as_str()).collect();
    let (kind, verb) = if only(&|e| lock::is_lockfile(file_name(&e.path)) || is_manifest(&e.path)) {
        ("chore(deps)".to_string(), "update dependencies".to_string())
    } else if only(&|e| is_doc(&e.path)) {
        ("docs".to_string(), "update documentation".to_string())
    } else if !test_files.is_empty() && test_files.len() == real.len() {
        ("test".to_string(), "update tests".to_string())
    } else if summary.added.iter().any(|s| !is_test(&s.path)) {
        let names: Vec<&str> = summary
            .added
            .iter()
            .filter(|s| !is_test(&s.path))
            .map(|s| s.name.as_str())
            .take(3)
            .collect();
        ("feat".to_string(), format!("add {}", names.join(", ")))
    } else if !summary.modified.is_empty() {
        let names: Vec<&str> = summary
            .modified
            .iter()
            .filter(|s| !is_test(&s.path))
            .map(|s| s.name.as_str())
            .take(3)
            .collect();
        (
            "refactor".to_string(),
            if names.is_empty() {
                "update code".into()
            } else {
                format!("update {}", names.join(", "))
            },
        )
    } else if !summary.format_only_files.is_empty() && summary.format_only_files.len() == real.len()
    {
        ("style".to_string(), "reformat code".to_string())
    } else {
        (
            "chore".to_string(),
            if locks.is_empty() {
                "update files".into()
            } else {
                "update files and lockfile".into()
            },
        )
    };
    let scope = scope_of(&paths)
        .map(|s| format!("({s})"))
        .unwrap_or_default();
    let kind_scope = if kind.contains('(') {
        kind
    } else {
        format!("{kind}{scope}")
    };
    let mut subject = format!("{kind_scope}: {verb}");
    if subject.chars().count() > 72 {
        subject = format!("{}…", subject.chars().take(71).collect::<String>());
    }
    format!("draft: {subject}")
}
