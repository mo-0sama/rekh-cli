//! Transitive reachability dead code reaper.
//!
//! Computes $L^*$ reachability closure from entrypoint frontier $L_0$, identifies
//! unreachable dead symbols and dormant dependencies, and provides crash-safe
//! `--clean` removal verified by `WorkspaceRollbackGuard`.

use anyhow::Result;
use ignore::WalkBuilder;
use scout_core::Lang;
use scout_store::snapshot::WorkspaceRollbackGuard;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadSymbol {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub line_start: usize,
    pub line_end: usize,
    pub byte_length: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadDependency {
    pub manifest_path: String,
    pub package_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeadCodeReport {
    pub dead_symbols: Vec<DeadSymbol>,
    pub dead_dependencies: Vec<DeadDependency>,
    pub total_bytes_salvageable: usize,
    pub cleaned: bool,
    pub verification_passed: bool,
}

impl DeadCodeReport {
    pub fn render(&self, _budget: usize) -> String {
        let mut out = String::new();
        out.push_str("# Dead Code & Dependency Analysis\n\n");

        if self.dead_symbols.is_empty() {
            out.push_str("✓ Zero unreachable symbols detected.\n\n");
        } else {
            out.push_str(&format!(
                "Found {} unreachable symbols ({:.2} KB salvageable):\n",
                self.dead_symbols.len(),
                self.total_bytes_salvageable as f64 / 1024.0
            ));
            for s in &self.dead_symbols {
                out.push_str(&format!(
                    "- `{}` ({}) at {}:{}-{}\n",
                    s.name, s.kind, s.path, s.line_start, s.line_end
                ));
            }
            out.push('\n');
        }

        if self.dead_dependencies.is_empty() {
            out.push_str("✓ Zero dormant dependencies detected.\n");
        } else {
            out.push_str(&format!(
                "Found {} unused dependencies in workspace manifests:\n",
                self.dead_dependencies.len()
            ));
            for d in &self.dead_dependencies {
                out.push_str(&format!("- `{}` in {}\n", d.package_name, d.manifest_path));
            }
        }

        out
    }
}

/// Scan for unreachable symbols and unused dependencies.
pub fn scan_dead_code(root: &Path) -> Result<DeadCodeReport> {
    let mut symbols_by_name: HashMap<String, Vec<DeadSymbol>> = HashMap::new();
    let mut call_graph: HashMap<String, HashSet<String>> = HashMap::new();
    let mut live_frontier: VecDeque<String> = VecDeque::new();
    let mut all_defined_names: HashSet<String> = HashSet::new();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lang = Lang::from_path(path);
            if crate::get_language(lang).is_some() {
                if let Ok(content) = fs::read_to_string(path) {
                    let rel_path = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    if let Ok(extracted) =
                        crate::symbols::extract_symbols(&rel_path, &content, lang)
                    {
                        for s in &extracted.symbols {
                            all_defined_names.insert(s.name.clone());
                            let byte_length = s.line_end.saturating_sub(s.line_start) as usize + 1;
                            let dead_sym = DeadSymbol {
                                path: rel_path.clone(),
                                name: s.name.clone(),
                                kind: s.kind.clone(),
                                line_start: s.line_start as usize,
                                line_end: s.line_end as usize,
                                byte_length,
                            };

                            // Strict entrypoint classification
                            let is_entrypoint = s.name == "main"
                                || s.name == "run"
                                || s.name.starts_with("test_")
                                || (rel_path.ends_with("lib.rs") && s.signature.starts_with("pub"))
                                || (rel_path.ends_with("index.ts")
                                    && s.signature.starts_with("export"));

                            if is_entrypoint {
                                live_frontier.push_back(s.name.clone());
                            }

                            symbols_by_name
                                .entry(s.name.clone())
                                .or_default()
                                .push(dead_sym);
                        }

                        // Map references within symbol boundaries as outgoing call graph edges
                        for s in &extracted.symbols {
                            for r in &extracted.refs {
                                if r.line >= s.line_start
                                    && r.line <= s.line_end
                                    && r.name != s.name
                                {
                                    call_graph
                                        .entry(s.name.clone())
                                        .or_default()
                                        .insert(r.name.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Compute transitive reachability closure L*
    let mut reachable: HashSet<String> = HashSet::new();
    while let Some(current) = live_frontier.pop_front() {
        if reachable.insert(current.clone()) {
            if let Some(callees) = call_graph.get(&current) {
                for callee in callees {
                    if all_defined_names.contains(callee) && !reachable.contains(callee) {
                        live_frontier.push_back(callee.clone());
                    }
                }
            }
        }
    }

    // 3. Any declared symbol not reachable from entrypoints is dead
    let mut dead_symbols = Vec::new();
    let mut total_bytes = 0;

    for (name, sym_list) in &symbols_by_name {
        if !reachable.contains(name) {
            for s in sym_list {
                total_bytes += s.byte_length;
                dead_symbols.push(s.clone());
            }
        }
    }

    // Sort dead symbols by path and line_start for deterministic reporting
    dead_symbols.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.line_start.cmp(&b.line_start))
    });

    let dead_dependencies = audit_unused_dependencies(root);

    Ok(DeadCodeReport {
        dead_symbols,
        dead_dependencies,
        total_bytes_salvageable: total_bytes,
        cleaned: false,
        verification_passed: true,
    })
}

/// Concatenated text of every file under `root` (gitignore-aware) whose extension is in `exts`.
fn source_corpus(root: &Path, exts: &[&str]) -> String {
    let mut corpus = String::new();
    for entry in WalkBuilder::new(root).git_ignore(true).build().flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.contains(&e))
        {
            if let Ok(code) = fs::read_to_string(path) {
                corpus.push_str(&code);
                corpus.push('\n');
            }
        }
    }
    corpus
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .to_string()
}

/// Dormant dependencies across Cargo (`Cargo.toml`), npm (`package.json`) and NuGet (`*.csproj`).
fn audit_unused_dependencies(root: &Path) -> Vec<DeadDependency> {
    let mut cargo_files = Vec::new();
    let mut package_jsons = Vec::new();
    let mut csprojs = Vec::new();
    for entry in WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build()
        .flatten()
    {
        let p = entry.path();
        if !p.is_file() || p.components().any(|c| c.as_os_str() == "node_modules") {
            continue;
        }
        match p.file_name().and_then(|f| f.to_str()) {
            Some("Cargo.toml") => cargo_files.push(p.to_path_buf()),
            Some("package.json") => package_jsons.push(p.to_path_buf()),
            Some(n) if n.ends_with(".csproj") => csprojs.push(p.to_path_buf()),
            _ => {}
        }
    }

    let mut dead = Vec::new();

    if !cargo_files.is_empty() {
        let corpus = source_corpus(root, &["rs"]);
        for cargo_toml in cargo_files {
            let Ok(manifest) = fs::read_to_string(&cargo_toml) else {
                continue;
            };
            let Ok(toml::Value::Table(parsed)) = manifest.parse::<toml::Value>() else {
                continue;
            };
            let Some(toml::Value::Table(deps)) = parsed.get("dependencies") else {
                continue;
            };
            for (dep_name, spec) in deps {
                // `package = "real-name"` renames: the import uses the key, but check both.
                let real = spec
                    .get("package")
                    .and_then(|p| p.as_str())
                    .unwrap_or(dep_name);
                let used = [dep_name.as_str(), real].iter().any(|n| {
                    let norm = n.replace('-', "_");
                    corpus.contains(&format!("use {norm};"))
                        || corpus.contains(&format!("use {norm}::"))
                        || corpus.contains(&format!("extern crate {norm};"))
                        || corpus.contains(&format!("{norm}::"))
                        || corpus.contains(&format!("{norm}!"))
                });
                if !used {
                    dead.push(DeadDependency {
                        manifest_path: rel(root, &cargo_toml),
                        package_name: dep_name.clone(),
                    });
                }
            }
        }
    }

    if !package_jsons.is_empty() {
        let corpus = source_corpus(
            root,
            &["js", "jsx", "mjs", "cjs", "ts", "tsx", "vue", "svelte"],
        );
        for pj in package_jsons {
            let Ok(text) = fs::read_to_string(&pj) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let Some(deps) = v.get("dependencies").and_then(|d| d.as_object()) else {
                continue;
            };
            for name in deps.keys() {
                if name.starts_with("@types/") {
                    continue;
                }
                let used = ["'", "\"", "`"].iter().any(|q| {
                    corpus.contains(&format!("{q}{name}{q}"))
                        || corpus.contains(&format!("{q}{name}/"))
                });
                if !used {
                    dead.push(DeadDependency {
                        manifest_path: rel(root, &pj),
                        package_name: name.clone(),
                    });
                }
            }
        }
    }

    if !csprojs.is_empty() {
        let corpus = source_corpus(root, &["cs", "cshtml", "razor"]);
        let usings: Vec<&str> = corpus
            .lines()
            .filter_map(|l| l.trim().strip_prefix("using "))
            .map(|u| u.trim_end_matches(';').trim())
            .collect();
        let build_only = [
            "Analyzers",
            "Test.Sdk",
            "coverlet",
            ".runner",
            "SourceLink",
            "StyleCop",
            "Roslynator",
        ];
        let re = regex::Regex::new(r#"<PackageReference\s+[^>]*?Include="([^"]+)""#)
            .expect("valid regex literal");
        for cs in csprojs {
            let Ok(text) = fs::read_to_string(&cs) else {
                continue;
            };
            for c in re.captures_iter(&text) {
                let id = &c[1];
                if build_only.iter().any(|b| id.contains(b)) {
                    continue;
                }
                let used = usings.iter().any(|u| {
                    u.starts_with(id) || (id.starts_with(u) && u.matches('.').count() >= 1)
                }) || corpus.contains(&format!("{id}."));
                if !used {
                    dead.push(DeadDependency {
                        manifest_path: rel(root, &cs),
                        package_name: id.to_string(),
                    });
                }
            }
        }
    }

    dead
}

/// Clean dead code safely under WorkspaceRollbackGuard.
pub fn clean_dead_code(root: &Path) -> Result<DeadCodeReport> {
    let mut report = scan_dead_code(root)?;
    if report.dead_symbols.is_empty() && report.dead_dependencies.is_empty() {
        report.cleaned = true;
        report.verification_passed = true;
        return Ok(report);
    }

    // 1. Group dead symbols by target file
    let mut symbols_by_file: HashMap<PathBuf, Vec<DeadSymbol>> = HashMap::new();
    let mut paths_to_protect = Vec::new();

    for s in &report.dead_symbols {
        let p = root.join(&s.path);
        if !paths_to_protect.contains(&p) {
            paths_to_protect.push(p.clone());
        }
        symbols_by_file.entry(p).or_default().push(s.clone());
    }

    // Set up crash-safe rollback guard
    let guard = WorkspaceRollbackGuard::snapshot(&paths_to_protect)?;

    // 2. Perform reverse byte-offset deletions file-by-file
    for (file_path, mut dead_syms) in symbols_by_file {
        if let Ok(content) = fs::read_to_string(&file_path) {
            // Sort dead symbols descending by line_start
            dead_syms.sort_by(|a, b| b.line_start.cmp(&a.line_start));

            let line_starts: Vec<usize> = std::iter::once(0)
                .chain(content.match_indices('\n').map(|(i, _)| i + 1))
                .collect();

            let mut edits = Vec::new();
            for s in dead_syms {
                let start_line_idx = s.line_start.saturating_sub(1);
                let end_line_idx = s.line_end;

                let start_byte = line_starts.get(start_line_idx).copied().unwrap_or(0);
                let end_byte = line_starts
                    .get(end_line_idx)
                    .copied()
                    .unwrap_or(content.len());

                if start_byte < end_byte && end_byte <= content.len() {
                    edits.push(crate::morph::TextEdit {
                        start_byte,
                        end_byte,
                        replacement: String::new(),
                    });
                }
            }

            if let Ok(updated) = crate::morph::apply_edits(&content, edits) {
                let _ = fs::write(&file_path, updated);
            }
        }
    }

    // 3. Verify compiler check
    let check_cmd = std::process::Command::new("cargo")
        .args(["check", "--workspace", "--all-targets"])
        .current_dir(root)
        .status();

    let success = match check_cmd {
        Ok(status) => status.success(),
        Err(_) => false,
    };

    if success {
        guard.disarm();
        report.cleaned = true;
        report.verification_passed = true;
    } else {
        // Rollback occurs automatically on guard drop
        report.cleaned = false;
        report.verification_passed = false;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dead_code_report_render_clean() {
        let report = DeadCodeReport::default();
        let rendered = report.render(1000);
        assert!(rendered.contains("Zero unreachable symbols"));
    }

    #[test]
    fn test_transitive_dead_code_detection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();

        fs::write(
            src.join("main.rs"),
            r#"
fn main() {
    live_fn();
}

fn live_fn() {
    live_helper();
}

fn live_helper() {
    println!("live");
}

fn orphan_dead() {
    orphan_helper();
}

fn orphan_helper() {
    println!("orphan");
}
"#,
        )
        .unwrap();

        let report = scan_dead_code(root).unwrap();
        let dead_names: Vec<String> = report.dead_symbols.into_iter().map(|s| s.name).collect();
        assert!(dead_names.contains(&"orphan_dead".to_string()));
        assert!(dead_names.contains(&"orphan_helper".to_string()));
        assert!(!dead_names.contains(&"live_fn".to_string()));
        assert!(!dead_names.contains(&"live_helper".to_string()));
    }

    #[test]
    fn test_unused_dependencies_across_ecosystems() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::write(
            r.join("Cargo.toml"),
            "[package]\nname=\"x\"\nversion=\"0.1.0\"\n[dependencies]\nserde=\"1\"\nghostcrate=\"1\"\n",
        )
        .unwrap();
        fs::create_dir_all(r.join("src")).unwrap();
        fs::write(
            r.join("src/main.rs"),
            "use serde::Serialize;\nfn main() {}\n",
        )
        .unwrap();
        fs::write(
            r.join("package.json"),
            r#"{"dependencies":{"left-pad":"1","ghost-npm":"1","@types/node":"1"}}"#,
        )
        .unwrap();
        fs::write(r.join("a.ts"), "import pad from 'left-pad';\n").unwrap();
        fs::write(
            r.join("a.csproj"),
            r#"<Project><ItemGroup><PackageReference Include="Newtonsoft.Json" Version="13" /><PackageReference Include="Ghost.Pkg" Version="1" /><PackageReference Include="coverlet.collector" Version="1" /></ItemGroup></Project>"#,
        )
        .unwrap();
        fs::write(r.join("a.cs"), "using Newtonsoft.Json;\nclass A {}\n").unwrap();
        let mut names: Vec<String> = audit_unused_dependencies(r)
            .into_iter()
            .map(|d| d.package_name)
            .collect();
        names.sort();
        assert_eq!(names, vec!["Ghost.Pkg", "ghost-npm", "ghostcrate"]);
    }
}
