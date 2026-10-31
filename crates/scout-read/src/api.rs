use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct ApiItem {
    pub package: String,
    pub version: String,
    pub file: String,
    pub line: usize,
    pub signature: String,
    pub doc: String,
    /// Leading whitespace of the definition line; used only to rank top-level items first.
    #[serde(skip)]
    pub indent: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiLookupOutput {
    pub source_dir: PathBuf,
    pub package: String,
    pub version: String,
    pub items: Vec<ApiItem>,
    /// Version warnings, e.g. the installed package differs from the lockfile.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub notes: Vec<String>,
}

impl ApiLookupOutput {
    pub fn render(&self, budget: usize) -> String {
        let mut out = Vec::new();
        out.push(format!("[source: {}]", self.source_dir.display()));
        for n in &self.notes {
            out.push(format!("warning: {n}"));
        }

        if self.items.is_empty() {
            out.push(format!(
                "no matching definitions found for package {} {}",
                self.package, self.version
            ));
            return out.join("\n");
        }

        let mut current_budget = budget.saturating_sub(20);
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                out.push(String::new());
            }
            out.push(format!(
                "{} {} ({}:{})",
                item.package, item.version, item.file, item.line
            ));
            out.push(item.signature.clone());

            if !item.doc.is_empty() && current_budget > 30 {
                let doc_lines: Vec<&str> = item.doc.lines().collect();
                let mut kept_doc = Vec::new();
                for l in doc_lines {
                    let cost = scout_pack::tokens::count(l) + 1;
                    if cost > current_budget {
                        break;
                    }
                    current_budget = current_budget.saturating_sub(cost);
                    kept_doc.push(l);
                }
                if !kept_doc.is_empty() {
                    out.push(kept_doc.join("\n"));
                }
            }
        }

        out.join("\n")
    }
}

pub struct ApiLookupOptions<'a> {
    pub lang: Option<&'a str>,
    pub budget: usize,
}

/// Lookup offline API documentation and signatures for a symbol in a package.
pub fn lookup_api(root: &Path, query: &str, opts: &ApiLookupOptions) -> Result<ApiLookupOutput> {
    let (pkg_name, symbol_name) = parse_query(query);
    if !valid_package_name(&pkg_name) {
        return Err(anyhow!("invalid package name `{pkg_name}`"));
    }

    let lang = opts.lang.map(|l| l.to_ascii_lowercase());
    let lang_str = lang.as_deref();

    // 1. Rust resolution
    if lang_str.is_none() || lang_str == Some("rust") || lang_str == Some("rs") {
        if let Ok((source_dir, version)) = resolve_rust_package(root, &pkg_name) {
            let mut items =
                scan_rust_package(&source_dir, &pkg_name, &version, symbol_name.as_deref())?;
            rank_items(&mut items);
            let notes = Vec::new();
            return Ok(ApiLookupOutput {
                source_dir,
                package: pkg_name,
                version,
                items,
                notes,
            });
        }
    }

    // 2. TypeScript / JavaScript resolution
    if lang_str.is_none()
        || lang_str == Some("ts")
        || lang_str == Some("js")
        || lang_str == Some("typescript")
    {
        if let Ok((source_dir, version)) = resolve_ts_package(root, &pkg_name) {
            let mut items =
                scan_ts_package(&source_dir, &pkg_name, &version, symbol_name.as_deref())?;
            rank_items(&mut items);
            let notes = ts_lock_notes(root, &pkg_name, &version);
            return Ok(ApiLookupOutput {
                source_dir,
                package: pkg_name,
                version,
                items,
                notes,
            });
        }
    }

    // 3. Python resolution
    if lang_str.is_none() || lang_str == Some("py") || lang_str == Some("python") {
        if let Ok((source_dir, version)) = resolve_py_package(root, &pkg_name) {
            let mut items =
                scan_py_package(&source_dir, &pkg_name, &version, symbol_name.as_deref())?;
            rank_items(&mut items);
            let notes = Vec::new();
            return Ok(ApiLookupOutput {
                source_dir,
                package: pkg_name,
                version,
                items,
                notes,
            });
        }
    }

    Err(anyhow!(
        "could not find dependency package `{pkg_name}` in workspace lockfiles or virtual environments"
    ))
}

/// Package names become path components under dependency directories, so anything that could
/// climb out of them (`..`, absolute paths, backslashes, nested separators) is refused.
fn valid_package_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 || name.contains("..") || name.contains('\\') {
        return false;
    }
    let ok_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '/'));
    let slashes = name.matches('/').count();
    ok_chars && (slashes == 0 || (slashes == 1 && name.starts_with('@')))
}

/// Public, top-level definitions first (a free `pub fn` is what a path like `crate::name`
/// usually means), then the rest in file/line order.
fn rank_items(items: &mut [ApiItem]) {
    items.sort_by_key(|i| {
        let public = i.signature.starts_with("pub ") || i.signature.starts_with("export ");
        (i.indent > 0, !public)
    });
}

fn parse_query(query: &str) -> (String, Option<String>) {
    let query = query.trim();
    if let Some((pkg, sym)) = query.split_once("::") {
        let last_sym = sym.rsplit("::").next().unwrap_or(sym);
        (pkg.to_string(), Some(last_sym.to_string()))
    } else if let Some((pkg, sym)) = query.split_once('.') {
        let last_sym = sym.rsplit('.').next().unwrap_or(sym);
        (pkg.to_string(), Some(last_sym.to_string()))
    } else {
        (query.to_string(), None)
    }
}

// ----------------------------------------------------------------------------
// Rust resolution & scanning
// ----------------------------------------------------------------------------
fn resolve_rust_package(root: &Path, pkg_name: &str) -> Result<(PathBuf, String)> {
    let mut lock_path = root.join("Cargo.lock");
    if !lock_path.exists() {
        if root.join("engine").join("Cargo.lock").exists() {
            lock_path = root.join("engine").join("Cargo.lock");
        } else {
            // Check parent dirs
            let mut curr = root.parent();
            while let Some(p) = curr {
                let candidate = p.join("Cargo.lock");
                if candidate.exists() {
                    lock_path = candidate;
                    break;
                }
                curr = p.parent();
            }
        }
    }
    let version = if lock_path.exists() {
        let content = fs::read_to_string(&lock_path)
            .with_context(|| format!("reading {}", lock_path.display()))?;
        let pkgs = crate::lock::packages("Cargo.lock", &content);
        pkgs.and_then(|m| m.get(pkg_name).and_then(|s| s.iter().next().cloned()))
    } else {
        None
    };

    let cargo_home = std::env::var("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".cargo")
        });

    let registry_src = cargo_home.join("registry").join("src");
    if !registry_src.exists() {
        return Err(anyhow!(
            "CARGO_HOME registry not found at {}",
            registry_src.display()
        ));
    }

    let mut candidate_dirs = Vec::new();
    if let Ok(registries) = fs::read_dir(&registry_src) {
        for reg_entry in registries.flatten() {
            let reg_path = reg_entry.path();
            if reg_path.is_dir() {
                if let Ok(crates) = fs::read_dir(&reg_path) {
                    for crate_entry in crates.flatten() {
                        let c_path = crate_entry.path();
                        if c_path.is_dir() {
                            let dir_name = c_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("")
                                .to_string();
                            if let Some(rest) = dir_name.strip_prefix(pkg_name) {
                                if let Some(v) = rest.strip_prefix('-') {
                                    // `serde-derive-1.0` must not satisfy a lookup for `serde`.
                                    if v.starts_with(|c: char| c.is_ascii_digit()) {
                                        candidate_dirs.push((c_path, v.to_string()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(target_ver) = version {
        for (dir, ver) in &candidate_dirs {
            if ver == &target_ver {
                return Ok((dir.clone(), ver.clone()));
            }
        }
    }

    if let Some((first_dir, first_ver)) = candidate_dirs.into_iter().next() {
        return Ok((first_dir, first_ver));
    }

    Err(anyhow!(
        "crate `{pkg_name}` not found in CARGO_HOME registry"
    ))
}

fn scan_rust_package(
    source_dir: &Path,
    pkg_name: &str,
    version: &str,
    symbol: Option<&str>,
) -> Result<Vec<ApiItem>> {
    let mut items = Vec::new();
    let canonical_root = source_dir
        .canonicalize()
        .unwrap_or_else(|_| source_dir.to_path_buf());

    let mut files = Vec::new();
    collect_files(&canonical_root, "rs", &mut files);

    // Prioritize src/lib.rs, src/de.rs, etc.
    files.sort_by_key(|f| {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "lib.rs" {
            0
        } else if name == "main.rs" {
            1
        } else {
            2
        }
    });

    for f in files {
        // Safety: verify path stays within canonical_root
        if !f.starts_with(&canonical_root) {
            continue;
        }

        let content = match fs::read_to_string(&f) {
            Ok(c) => c,
            Err(_) => continue,
        };

        if let Some(sym) = symbol {
            if !content.contains(sym) {
                continue;
            }
        }

        let rel_path = f
            .strip_prefix(&canonical_root)
            .unwrap_or(&f)
            .to_string_lossy()
            .to_string();

        let lines: Vec<&str> = content.lines().collect();
        let mut doc_acc: Vec<String> = Vec::new();

        for (idx, &line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("///") || trimmed.starts_with("//!") {
                doc_acc.push(trimmed.to_string());
                continue;
            }

            let is_match = match symbol {
                Some(sym) => {
                    (trimmed.starts_with("pub fn ")
                        || trimmed.starts_with("pub async fn ")
                        || trimmed.starts_with("pub const fn ")
                        || trimmed.starts_with("pub unsafe fn ")
                        || trimmed.starts_with("pub struct ")
                        || trimmed.starts_with("pub enum ")
                        || trimmed.starts_with("pub trait ")
                        || trimmed.starts_with("pub type ")
                        || trimmed.starts_with("pub const ")
                        || trimmed.starts_with("fn "))
                        && contains_identifier(trimmed, sym)
                }
                None => {
                    trimmed.starts_with("pub fn ")
                        || trimmed.starts_with("pub struct ")
                        || trimmed.starts_with("pub enum ")
                        || trimmed.starts_with("pub trait ")
                }
            };

            if is_match {
                // Collect signature across wrapped lines
                let mut sig_parts = Vec::new();
                for &l in &lines[idx..lines.len().min(idx + 12)] {
                    let t = l.trim();
                    if t.ends_with('{') {
                        sig_parts.push(t.trim_end_matches('{').trim());
                        break;
                    } else if t.ends_with(';') {
                        sig_parts.push(t.trim_end_matches(';').trim());
                        break;
                    } else {
                        sig_parts.push(t);
                    }
                }
                let signature = sig_parts.join(" ");

                items.push(ApiItem {
                    indent: line.len() - line.trim_start().len(),
                    package: pkg_name.to_string(),
                    version: version.to_string(),
                    file: rel_path.clone(),
                    line: idx + 1,
                    signature,
                    doc: doc_acc.join("\n"),
                });

                if items.len() >= 10 {
                    return Ok(items);
                }
            }

            if !trimmed.is_empty() {
                doc_acc.clear();
            }
        }
    }

    Ok(items)
}

// ----------------------------------------------------------------------------
// TypeScript resolution & scanning
// ----------------------------------------------------------------------------
fn resolve_ts_package(root: &Path, pkg_name: &str) -> Result<(PathBuf, String)> {
    let pkg_dir = root.join("node_modules").join(pkg_name);
    if !pkg_dir.is_dir() {
        return Err(anyhow!("package `{pkg_name}` not found in node_modules"));
    }
    ensure_within(&pkg_dir, root)?;

    let pkg_json = pkg_dir.join("package.json");
    let version = if pkg_json.exists() {
        let content = fs::read_to_string(&pkg_json)?;
        let val: serde_json::Value = serde_json::from_str(&content).unwrap_or_default();
        val.get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("0.0.0")
            .to_string()
    } else {
        "0.0.0".to_string()
    };

    Ok((pkg_dir, version))
}

fn scan_ts_package(
    source_dir: &Path,
    pkg_name: &str,
    version: &str,
    symbol: Option<&str>,
) -> Result<Vec<ApiItem>> {
    let mut items = Vec::new();
    let canonical_root = source_dir
        .canonicalize()
        .unwrap_or_else(|_| source_dir.to_path_buf());

    let mut files = Vec::new();
    collect_files(&canonical_root, "ts", &mut files);

    for f in files {
        if !f.starts_with(&canonical_root) {
            continue;
        }

        let content = match fs::read_to_string(&f) {
            Ok(c) => c,
            Err(_) => continue,
        };

        if let Some(sym) = symbol {
            if !content.contains(sym) {
                continue;
            }
        }

        let rel_path = f
            .strip_prefix(&canonical_root)
            .unwrap_or(&f)
            .to_string_lossy()
            .to_string();

        let lines: Vec<&str> = content.lines().collect();
        let mut doc_acc: Vec<String> = Vec::new();

        for (idx, &line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("/**") || trimmed.starts_with('*') || trimmed.starts_with("//") {
                doc_acc.push(trimmed.to_string());
                continue;
            }

            let is_match = match symbol {
                Some(sym) => {
                    (trimmed.starts_with("export function ")
                        || trimmed.starts_with("export class ")
                        || trimmed.starts_with("export interface ")
                        || trimmed.starts_with("export type ")
                        || trimmed.starts_with("export const ")
                        || trimmed.contains(&format!("{sym}(")))
                        && contains_identifier(trimmed, sym)
                }
                None => {
                    trimmed.starts_with("export function ")
                        || trimmed.starts_with("export class ")
                        || trimmed.starts_with("export interface ")
                }
            };

            if is_match {
                items.push(ApiItem {
                    indent: line.len() - line.trim_start().len(),
                    package: pkg_name.to_string(),
                    version: version.to_string(),
                    file: rel_path.clone(),
                    line: idx + 1,
                    signature: trimmed
                        .trim_end_matches('{')
                        .trim_end_matches(';')
                        .trim()
                        .to_string(),
                    doc: doc_acc.join("\n"),
                });

                if items.len() >= 10 {
                    return Ok(items);
                }
            }

            if !trimmed.is_empty() {
                doc_acc.clear();
            }
        }
    }

    Ok(items)
}

// ----------------------------------------------------------------------------
// Python resolution & scanning
// ----------------------------------------------------------------------------
fn resolve_py_package(root: &Path, pkg_name: &str) -> Result<(PathBuf, String)> {
    let venv_candidates = [".venv", "venv", "env"];
    for v in &venv_candidates {
        let venv_dir = root.join(v);
        if venv_dir.is_dir() {
            let lib = venv_dir.join("lib");
            if let Ok(entries) = fs::read_dir(&lib) {
                for py_ver in entries.flatten() {
                    let sp = py_ver.path().join("site-packages");
                    let target = sp.join(pkg_name);
                    if target.is_dir() {
                        ensure_within(&target, root)?;
                        let version = py_dist_version(&sp, pkg_name)
                            .unwrap_or_else(|| "installed".to_string());
                        return Ok((target, version));
                    }
                }
            }
        }
    }

    Err(anyhow!(
        "package `{pkg_name}` not found in python virtual environments"
    ))
}

fn scan_py_package(
    source_dir: &Path,
    pkg_name: &str,
    version: &str,
    symbol: Option<&str>,
) -> Result<Vec<ApiItem>> {
    let mut items = Vec::new();
    let canonical_root = source_dir
        .canonicalize()
        .unwrap_or_else(|_| source_dir.to_path_buf());

    let mut files = Vec::new();
    collect_files(&canonical_root, "py", &mut files);

    for f in files {
        if !f.starts_with(&canonical_root) {
            continue;
        }

        let content = match fs::read_to_string(&f) {
            Ok(c) => c,
            Err(_) => continue,
        };

        if let Some(sym) = symbol {
            if !content.contains(sym) {
                continue;
            }
        }

        let rel_path = f
            .strip_prefix(&canonical_root)
            .unwrap_or(&f)
            .to_string_lossy()
            .to_string();

        let lines: Vec<&str> = content.lines().collect();

        for (idx, &line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            let is_match = match symbol {
                Some(sym) => {
                    (trimmed.starts_with("def ") || trimmed.starts_with("class "))
                        && contains_identifier(trimmed, sym)
                }
                None => trimmed.starts_with("def ") || trimmed.starts_with("class "),
            };

            if is_match {
                // Collect following docstring if present
                let mut doc = String::new();
                if idx + 1 < lines.len() && lines[idx + 1].trim().starts_with("\"\"\"") {
                    let mut doc_lines = Vec::new();
                    for &dl in &lines[idx + 1..lines.len().min(idx + 15)] {
                        doc_lines.push(dl.trim());
                        if dl.trim().ends_with("\"\"\"") && doc_lines.len() > 1 {
                            break;
                        }
                    }
                    doc = doc_lines.join("\n");
                }

                items.push(ApiItem {
                    indent: line.len() - line.trim_start().len(),
                    package: pkg_name.to_string(),
                    version: version.to_string(),
                    file: rel_path.clone(),
                    line: idx + 1,
                    signature: trimmed.trim_end_matches(':').trim().to_string(),
                    doc,
                });

                if items.len() >= 10 {
                    return Ok(items);
                }
            }
        }
    }

    Ok(items)
}

fn contains_identifier(line: &str, ident: &str) -> bool {
    let bytes = line.as_bytes();
    let ident_bytes = ident.as_bytes();
    let mut i = 0;
    while i + ident_bytes.len() <= bytes.len() {
        if &bytes[i..i + ident_bytes.len()] == ident_bytes {
            let left_ok = i == 0 || !is_ident_char(bytes[i - 1]);
            let right_ok = i + ident_bytes.len() == bytes.len()
                || !is_ident_char(bytes[i + ident_bytes.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// A resolved dependency directory must canonicalize to somewhere under `base`.
fn ensure_within(dir: &Path, base: &Path) -> Result<()> {
    let canon = dir.canonicalize()?;
    let base = base.canonicalize()?;
    if canon.starts_with(&base) {
        Ok(())
    } else {
        Err(anyhow!(
            "{} resolves outside the workspace; refusing to read it",
            dir.display()
        ))
    }
}

/// Warn when the installed package differs from what `package-lock.json` pins.
fn ts_lock_notes(root: &Path, pkg: &str, installed: &str) -> Vec<String> {
    let Ok(content) = fs::read_to_string(root.join("package-lock.json")) else {
        return Vec::new();
    };
    let Some(pkgs) = crate::lock::packages("package-lock.json", &content) else {
        return Vec::new();
    };
    match pkgs.get(pkg) {
        Some(vs) if !vs.is_empty() && !vs.contains(installed) => vec![format!(
            "installed {pkg} {installed} differs from package-lock.json ({})",
            vs.iter().cloned().collect::<Vec<_>>().join(", ")
        )],
        _ => Vec::new(),
    }
}

/// Version from `<pkg>-<version>.dist-info` next to the package, if present.
fn py_dist_version(site_packages: &Path, pkg: &str) -> Option<String> {
    let norm = pkg.replace('-', "_").to_ascii_lowercase();
    for e in fs::read_dir(site_packages).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".dist-info") else {
            continue;
        };
        let Some((n, v)) = stem.rsplit_once('-') else {
            continue;
        };
        if n.replace('-', "_").to_ascii_lowercase() == norm {
            return Some(v.to_string());
        }
    }
    None
}

const MAX_SCAN_DEPTH: usize = 12;
const MAX_SCAN_FILE_BYTES: u64 = 2 * 1024 * 1024;

fn collect_files(dir: &Path, target_ext: &str, out: &mut Vec<PathBuf>) {
    collect_files_at(dir, target_ext, out, 0);
}

fn collect_files_at(dir: &Path, target_ext: &str, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // `file_type` does not follow symlinks: links are skipped, so a package cannot point the
        // scan at files elsewhere on disk, and cycles cannot recurse forever.
        let Ok(ft) = entry.file_type() else { continue };
        let p = entry.path();
        if ft.is_dir() {
            collect_files_at(&p, target_ext, out, depth + 1);
        } else if ft.is_file()
            && p.extension().and_then(|e| e.to_str()) == Some(target_ext)
            && entry
                .metadata()
                .map(|m| m.len() <= MAX_SCAN_FILE_BYTES)
                .unwrap_or(false)
        {
            out.push(p);
        }
    }
}
