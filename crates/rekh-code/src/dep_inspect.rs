//! Locked dependency source inspector (`dep-inspect`).
//!
//! Resolves the exact version pinned by the workspace lockfile, reads that version's source from
//! a *local* cache only (cargo registry, `node_modules`, `.venv` site-packages, NuGet cache) and
//! returns a token-budgeted skeleton plus an expand handle for the full bodies. The module never
//! touches the network: when the locked version is not on disk the result says so.

use crate::extract_symbols;
use anyhow::{anyhow, bail, Result};
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use scout_core::Lang;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Token ceiling for the emitted skeleton (spec: under 300).
pub const SKELETON_TOKEN_BUDGET: usize = 280;
const MAX_FILES: usize = 4000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "tests",
    "test",
    "__tests__",
    "benches",
    "examples",
    "target",
    "__pycache__",
    ".git",
    "docs",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ecosystem {
    Cargo,
    Npm,
    Python,
    Nuget,
}

impl Ecosystem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Python => "python",
            Self::Nuget => "nuget",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "cargo" | "rust" => Some(Self::Cargo),
            "npm" | "node" | "ts" | "js" => Some(Self::Npm),
            "python" | "py" | "pip" => Some(Self::Python),
            "nuget" | "dotnet" | ".net" | "csharp" => Some(Self::Nuget),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepStatus {
    Found,
    SymbolNotFound,
    /// The locked version is not in any local cache; nothing was downloaded.
    NotCachedLocally,
}

/// Machine locations of the per-user caches. Tests construct this explicitly.
#[derive(Debug, Clone)]
pub struct DepEnv {
    pub cargo_home: PathBuf,
    pub nuget_packages: PathBuf,
}

impl DepEnv {
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            cargo_home: std::env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cargo")),
            nuget_packages: std::env::var_os("NUGET_PACKAGES")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".nuget").join("packages")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepInspectResult {
    pub ecosystem: Ecosystem,
    pub package: String,
    pub locked_version: String,
    pub symbol: Option<String>,
    pub status: DepStatus,
    pub source_dir: Option<String>,
    pub skeleton: String,
    pub expand_handle: Option<String>,
    pub matches: usize,
    pub tokens: usize,
    pub cache_hit: bool,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Rejects names that could escape the cache directory.
fn validate_package(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.contains("..")
        && !name.contains('\\')
        && !name.starts_with('/')
        && name.matches('/').count() <= usize::from(name.starts_with('@'))
        && !name.chars().any(|c| c.is_control());
    if ok {
        Ok(())
    } else {
        bail!("invalid package name `{name}`")
    }
}

fn py_norm(name: &str) -> String {
    name.to_ascii_lowercase().replace(['-', '.'], "_")
}

// ---------------------------------------------------------------- lockfile resolution

fn lock_toml_version(path: &Path, name: &str, norm: fn(&str) -> String) -> Option<Vec<String>> {
    let text = fs::read_to_string(path).ok()?;
    let doc: toml::Value = toml::from_str(&text).ok()?;
    let mut versions: Vec<String> = doc
        .get("package")?
        .as_array()?
        .iter()
        .filter(|p| {
            p.get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| norm(n) == norm(name))
        })
        // Workspace members and path deps carry no `source` and are never in a cache.
        .filter(|p| path.file_name().is_none_or(|f| f != "Cargo.lock") || p.get("source").is_some())
        .filter_map(|p| p.get("version")?.as_str().map(str::to_string))
        .collect();
    versions.sort();
    versions.dedup();
    (!versions.is_empty()).then_some(versions)
}

fn npm_locked(root: &Path, name: &str) -> Option<String> {
    if let Ok(text) = fs::read_to_string(root.join("package-lock.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(ver) = v
                .pointer(&format!(
                    "/packages/{}/version",
                    format!("node_modules/{name}")
                        .replace('~', "~0")
                        .replace('/', "~1")
                ))
                .and_then(|x| x.as_str())
            {
                return Some(ver.to_string());
            }
            if let Some(ver) = v
                .get("dependencies")
                .and_then(|d| d.get(name))
                .and_then(|d| d.get("version"))
                .and_then(|x| x.as_str())
            {
                return Some(ver.to_string());
            }
        }
    }
    let text = fs::read_to_string(root.join("pnpm-lock.yaml")).ok()?;
    let esc = regex::escape(name);
    // v6+/v9 `name@1.2.3:` (optionally quoted / slash-prefixed) and v5 `/name/1.2.3:`.
    let at = Regex::new(&format!(r#"(?m)^\s{{2}}['"]?/?{esc}@(\d[^\s'":()]*)"#)).ok()?;
    if let Some(c) = at.captures(&text) {
        return Some(c[1].to_string());
    }
    let slash = Regex::new(&format!(r"(?m)^\s{{2}}/{esc}/(\d[^\s:_]*)")).ok()?;
    slash.captures(&text).map(|c| c[1].to_string())
}

fn nuget_locked(root: &Path, name: &str) -> Option<String> {
    let lname = name.to_ascii_lowercase();
    if let Ok(text) = fs::read_to_string(root.join("packages.lock.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(frameworks) = v.get("dependencies").and_then(|d| d.as_object()) {
                for deps in frameworks.values() {
                    if let Some(map) = deps.as_object() {
                        for (k, d) in map {
                            if k.to_ascii_lowercase() == lname {
                                if let Some(r) = d.get("resolved").and_then(|r| r.as_str()) {
                                    return Some(r.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let text = fs::read_to_string(root.join("obj").join("project.assets.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("libraries")?.as_object()?.keys().find_map(|k| {
        let (n, ver) = k.split_once('/')?;
        (n.to_ascii_lowercase() == lname).then(|| ver.to_string())
    })
}

/// (version, other locked versions) for `name` in `eco`'s lockfiles under `root`.
pub fn resolve_locked_version(
    root: &Path,
    eco: Ecosystem,
    name: &str,
) -> Option<(String, Vec<String>)> {
    validate_package(name).ok()?;
    let mut versions = match eco {
        Ecosystem::Cargo => lock_toml_version(&root.join("Cargo.lock"), name, str::to_string)?,
        Ecosystem::Npm => vec![npm_locked(root, name)?],
        Ecosystem::Python => lock_toml_version(&root.join("uv.lock"), name, py_norm)
            .or_else(|| lock_toml_version(&root.join("poetry.lock"), name, py_norm))?,
        Ecosystem::Nuget => vec![nuget_locked(root, name)?],
    };
    // Highest by plain string order is deterministic; multiple versions are reported to the caller.
    let chosen = versions.pop()?;
    Some((chosen, versions))
}

// ---------------------------------------------------------------- local cache discovery

fn sorted_children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Directory holding exactly the locked version's source, if present locally.
pub fn locate_source_dir(
    root: &Path,
    env: &DepEnv,
    eco: Ecosystem,
    name: &str,
    version: &str,
) -> Option<PathBuf> {
    validate_package(name).ok()?;
    match eco {
        Ecosystem::Cargo => {
            let want = format!("{name}-{version}");
            sorted_children(&env.cargo_home.join("registry").join("src"))
                .into_iter()
                .map(|idx| idx.join(&want))
                .find(|p| p.is_dir())
        }
        Ecosystem::Npm => {
            let dir = root.join("node_modules").join(name);
            let pkg: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(dir.join("package.json")).ok()?).ok()?;
            // Installed tree must match the lock; otherwise it is not the locked source.
            (pkg.get("version")?.as_str()? == version).then_some(dir)
        }
        Ecosystem::Python => {
            let want = py_norm(name);
            let venv_lib = root.join(".venv").join("lib");
            for py in sorted_children(&venv_lib) {
                let site = py.join("site-packages");
                // Windows layout: .venv/Lib/site-packages is handled by the caller's layout too.
                let Some(info) = sorted_children(&site).into_iter().find(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.strip_suffix(".dist-info"))
                        .and_then(|n| n.split_once('-'))
                        .is_some_and(|(n, v)| py_norm(n) == want && v == version)
                }) else {
                    continue;
                };
                let top = fs::read_to_string(info.join("top_level.txt")).unwrap_or_default();
                let module = top
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with('_'))
                    .map(str::to_string)
                    .unwrap_or_else(|| want.clone());
                let dir = site.join(&module);
                if dir.is_dir() {
                    return Some(dir);
                }
                let file = site.join(format!("{module}.py"));
                if file.is_file() {
                    return Some(site);
                }
            }
            None
        }
        Ecosystem::Nuget => {
            let dir = env
                .nuget_packages
                .join(name.to_ascii_lowercase())
                .join(version);
            dir.is_dir().then_some(dir)
        }
    }
}

fn collect_source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_FILES {
        return;
    }
    for p in sorted_children(dir) {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if p.is_dir() {
            if !SKIP_DIRS.contains(&name) {
                collect_source_files(&p, out);
            }
        } else if !name.ends_with(".min.js")
            && Lang::from_path(&p) != Lang::Other
            && fs::metadata(&p).is_ok_and(|m| m.len() <= MAX_FILE_BYTES)
        {
            out.push(p);
            if out.len() >= MAX_FILES {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------- symbol extraction

struct Hit {
    rel: String,
    line: u32,
    qualified: String,
    signature: String,
    docs: Vec<String>,
    body: String,
}

fn is_public(lang: Lang, signature: &str, name: &str) -> bool {
    match lang {
        Lang::Rust => signature.starts_with("pub ") || signature.starts_with("pub\t"),
        Lang::Python => !name.starts_with('_'),
        _ => true,
    }
}

fn doc_lines(lines: &[&str], line_start: usize) -> Vec<String> {
    let mut docs = Vec::new();
    let mut i = line_start.saturating_sub(1);
    while i > 0 {
        let t = lines[i - 1].trim();
        let is_doc = t.starts_with("///")
            || t.starts_with("/**")
            || t.starts_with('*')
            || t.starts_with("///")
            || t.starts_with("#[");
        if !is_doc {
            break;
        }
        if !t.starts_with("#[") {
            docs.push(t.to_string());
        }
        i -= 1;
    }
    docs.reverse();
    docs
}

fn find_hits(src_root: &Path, files: &[PathBuf], symbol: Option<&str>) -> Vec<Hit> {
    let mut hits = Vec::new();
    for f in files {
        let Ok(content) = fs::read_to_string(f) else {
            continue;
        };
        let lang = Lang::from_path(f);
        let rel = f
            .strip_prefix(src_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(analysis) = extract_symbols(&rel, &content, lang) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        for s in analysis.symbols {
            if symbol.is_some_and(|q| s.name != q) || !is_public(lang, &s.signature, &s.name) {
                continue;
            }
            let (a, b) = (s.line_start as usize, s.line_end as usize);
            let body = lines
                .get(a.saturating_sub(1)..b.min(lines.len()))
                .map(|l| l.join("\n"))
                .unwrap_or_default();
            let qualified = match &s.parent {
                Some(p) => format!("{p}::{}", s.name),
                None => s.name.clone(),
            };
            hits.push(Hit {
                rel: rel.clone(),
                line: s.line_start,
                qualified,
                signature: s.signature.clone(),
                docs: doc_lines(&lines, a),
                body,
            });
        }
    }
    hits.sort_by(|x, y| (&x.rel, x.line).cmp(&(&y.rel, y.line)));
    hits
}

/// Builds the skeleton under the token budget; returns (markdown, tokens).
fn render_skeleton(header: &str, hits: &[Hit], with_docs: bool) -> (String, usize) {
    let mut out = String::from(header);
    let mut shown = 0;
    for h in hits {
        let mut entry = String::new();
        if with_docs {
            for d in h.docs.iter().take(3) {
                entry.push_str(d);
                entry.push('\n');
            }
        }
        entry.push_str(&format!("{}  // {}:{}\n", h.signature, h.rel, h.line));
        let candidate = format!("{out}{entry}");
        if scout_pack::tokens::count(&candidate) + 12 > SKELETON_TOKEN_BUDGET && shown > 0 {
            break;
        }
        out = candidate;
        shown += 1;
    }
    if shown < hits.len() {
        out.push_str(&format!(
            "... +{} more (expand handle has all)\n",
            hits.len() - shown
        ));
    }
    let tokens = scout_pack::tokens::count(&out);
    (out, tokens)
}

fn cache_lookup(
    store: &Store,
    eco: Ecosystem,
    pkg: &str,
    ver: &str,
    query: &str,
) -> Result<Option<(String, String)>> {
    Ok(store
        .conn()
        .query_row(
            "SELECT skeleton_markdown, expand_handle FROM dep_source_cache
             WHERE ecosystem = ?1 AND package_name = ?2 AND locked_version = ?3
               AND symbol_query = ?4",
            params![eco.as_str(), pkg, ver, query],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Inspect `package` (optionally one `symbol`) at its locked version, local caches only.
pub fn dep_inspect(
    root: &Path,
    env: &DepEnv,
    store: &Store,
    ecosystem: Option<Ecosystem>,
    package: &str,
    symbol: Option<&str>,
) -> Result<DepInspectResult> {
    validate_package(package)?;
    const ORDER: [Ecosystem; 4] = [
        Ecosystem::Cargo,
        Ecosystem::Npm,
        Ecosystem::Python,
        Ecosystem::Nuget,
    ];
    let candidates: Vec<Ecosystem> = ecosystem.map_or_else(|| ORDER.to_vec(), |e| vec![e]);
    let (eco, version, others) = candidates
        .iter()
        .find_map(|&e| resolve_locked_version(root, e, package).map(|(v, o)| (e, v, o)))
        .ok_or_else(|| {
            anyhow!(
                "`{package}` not found in any supported lockfile under {}",
                root.display()
            )
        })?;

    let query = symbol.unwrap_or_default();
    let mk = |status,
              source_dir: Option<String>,
              skeleton: String,
              handle: Option<String>,
              matches,
              cache_hit| {
        let tokens = scout_pack::tokens::count(&skeleton);
        DepInspectResult {
            ecosystem: eco,
            package: package.to_string(),
            locked_version: version.clone(),
            symbol: symbol.map(str::to_string),
            status,
            source_dir,
            skeleton,
            expand_handle: handle,
            matches,
            tokens,
            cache_hit,
        }
    };

    if let Some((skel, handle)) = cache_lookup(store, eco, package, &version, query)? {
        if store.get(&handle)?.is_some() {
            let n = skel.lines().filter(|l| l.contains("  // ")).count();
            return Ok(mk(DepStatus::Found, None, skel, Some(handle), n, true));
        }
    }

    let Some(dir) = locate_source_dir(root, env, eco, package, &version) else {
        let note = format!(
            "{} {package}@{version} is locked but its source is not in a local cache (offline; nothing fetched)\n",
            eco.as_str()
        );
        return Ok(mk(DepStatus::NotCachedLocally, None, note, None, 0, false));
    };

    let scan_root = if eco == Ecosystem::Cargo && dir.join("src").is_dir() {
        dir.join("src")
    } else {
        dir.clone()
    };
    let mut files = Vec::new();
    collect_source_files(&scan_root, &mut files);
    let hits = find_hits(&scan_root, &files, symbol);

    let mut header = format!("{} {package}@{version}", eco.as_str());
    if !others.is_empty() {
        header.push_str(&format!(" (also locked: {})", others.join(", ")));
    }
    header.push('\n');
    let source_dir = Some(dir.to_string_lossy().into_owned());

    if hits.is_empty() {
        let skel = format!(
            "{header}no public symbol {} found in locked source\n",
            symbol.map_or("matches".to_string(), |s| format!("`{s}`"))
        );
        return Ok(mk(
            DepStatus::SymbolNotFound,
            source_dir,
            skel,
            None,
            0,
            false,
        ));
    }

    let (skeleton, _) = render_skeleton(&header, &hits, symbol.is_some());
    let mut full = String::new();
    for h in &hits {
        full.push_str(&format!("// {}:{} {}\n", h.rel, h.line, h.qualified));
        for d in &h.docs {
            full.push_str(d);
            full.push('\n');
        }
        full.push_str(&h.body);
        full.push_str("\n\n");
    }
    let handle = store.put(
        "dep",
        &format!("{package}@{version} {query}"),
        full.as_bytes(),
    )?;
    store.conn().execute(
        "INSERT OR REPLACE INTO dep_source_cache
         (ecosystem, package_name, locked_version, symbol_query, skeleton_markdown,
          expand_handle, cached_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            eco.as_str(),
            package,
            version,
            query,
            skeleton,
            handle,
            now_ms()
        ],
    )?;
    Ok(mk(
        DepStatus::Found,
        source_dir,
        skeleton,
        Some(handle),
        hits.len(),
        false,
    ))
}

/// Result text trimmed to `budget` tokens; the expand handle (when any) is kept as the last line
/// so the full source stays reachable.
pub fn render_dep_inspect(r: &DepInspectResult, budget: usize) -> String {
    let mut lines: Vec<String> = r.skeleton.lines().map(str::to_string).collect();
    if let Some(h) = &r.expand_handle {
        let tail = format!("expand full source: [{h}]");
        let tail_cost = scout_pack::tokens::count(&tail) + 1;
        let body = scout_pack::budget::fit_lines(&lines, budget.saturating_sub(tail_cost));
        return format!("{body}{tail}\n");
    }
    if lines.is_empty() {
        lines.push(format!("{} {}: no output", r.ecosystem.as_str(), r.package));
    }
    scout_pack::budget::fit_lines(&lines, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fx {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        env: DepEnv,
        store: Store,
    }

    fn write(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    fn fixture() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        let env = DepEnv {
            cargo_home: tmp.path().join("cargo_home"),
            nuget_packages: tmp.path().join("nuget"),
        };
        let store = Store::open(&root).unwrap();
        Fx {
            _tmp: tmp,
            root,
            env,
            store,
        }
    }

    const RUST_V2: &str = "/// Widget docs.\n/// Second line.\npub struct Widget { pub id: u32 }\n\n/// Builds a widget.\npub fn make_widget(id: u32) -> Widget {\n    Widget { id: id + 2000 }\n}\n\nfn private_helper() {}\n";
    const RUST_V1: &str = "pub fn make_widget(id: u32) -> Widget { OLD_VERSION_BODY }\n";

    fn cargo_fixture(fx: &Fx) {
        write(
            &fx.root.join("Cargo.lock"),
            "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"widgets\"\nversion = \"2.0.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        );
        let reg = fx.env.cargo_home.join("registry/src/index.crates.io-abc");
        write(&reg.join("widgets-2.0.1/src/lib.rs"), RUST_V2);
        write(&reg.join("widgets-1.0.0/src/lib.rs"), RUST_V1);
    }

    #[test]
    fn cargo_reads_only_locked_version_and_caches() {
        let fx = fixture();
        cargo_fixture(&fx);
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "widgets",
            Some("make_widget"),
        )
        .unwrap();
        assert_eq!(r.status, DepStatus::Found);
        assert_eq!(r.ecosystem, Ecosystem::Cargo);
        assert_eq!(r.locked_version, "2.0.1");
        assert_eq!(r.matches, 1);
        assert!(r.skeleton.contains("pub fn make_widget(id: u32) -> Widget"));
        assert!(r.skeleton.contains("/// Builds a widget."));
        assert!(!r.skeleton.contains("OLD_VERSION_BODY"));
        assert!(r.tokens < 300, "tokens = {}", r.tokens);
        assert!(!r.cache_hit);
        let handle = r.expand_handle.clone().unwrap();
        let (_, body) = fx.store.get(&handle).unwrap().unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains("id + 2000") && !body.contains("OLD_VERSION_BODY"));

        // Second call is served from dep_source_cache even if the cache dir vanished.
        fs::remove_dir_all(&fx.env.cargo_home).unwrap();
        let again = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "widgets",
            Some("make_widget"),
        )
        .unwrap();
        assert!(again.cache_hit);
        assert_eq!(again.expand_handle, Some(handle));
        let rows: i64 = fx
            .store
            .conn()
            .query_row("SELECT COUNT(*) FROM dep_source_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    #[test]
    fn cargo_overview_lists_only_public_symbols_and_misses_are_reported() {
        let fx = fixture();
        cargo_fixture(&fx);
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            Some(Ecosystem::Cargo),
            "widgets",
            None,
        )
        .unwrap();
        assert!(r.skeleton.contains("pub struct Widget"));
        assert!(!r.skeleton.contains("private_helper"));
        let miss = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "widgets",
            Some("private_helper"),
        )
        .unwrap();
        assert_eq!(miss.status, DepStatus::SymbolNotFound);
        assert!(dep_inspect(&fx.root, &fx.env, &fx.store, None, "ghost", None).is_err());
    }

    #[test]
    fn locked_version_missing_from_cache_never_falls_back() {
        let fx = fixture();
        cargo_fixture(&fx);
        fs::remove_dir_all(
            fx.env
                .cargo_home
                .join("registry/src/index.crates.io-abc/widgets-2.0.1"),
        )
        .unwrap();
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "widgets",
            Some("make_widget"),
        )
        .unwrap();
        assert_eq!(r.status, DepStatus::NotCachedLocally);
        assert!(r.expand_handle.is_none());
        assert!(!r.skeleton.contains("OLD_VERSION_BODY"));
    }

    #[test]
    fn path_dependencies_without_source_are_not_resolved() {
        let fx = fixture();
        cargo_fixture(&fx);
        assert!(resolve_locked_version(&fx.root, Ecosystem::Cargo, "app").is_none());
    }

    #[test]
    fn npm_package_lock_and_pnpm_lock() {
        let fx = fixture();
        write(
            &fx.root.join("package-lock.json"),
            "{\"lockfileVersion\":3,\"packages\":{\"\":{},\"node_modules/@acme/kit\":{\"version\":\"3.1.0\"}}}",
        );
        let pkg = fx.root.join("node_modules/@acme/kit");
        write(
            &pkg.join("package.json"),
            "{\"name\":\"@acme/kit\",\"version\":\"3.1.0\"}",
        );
        write(
            &pkg.join("index.ts"),
            "/** Adds. */\nexport function addKit(a: number, b: number): number {\n  return a + b;\n}\n",
        );
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "@acme/kit",
            Some("addKit"),
        )
        .unwrap();
        assert_eq!(
            (r.ecosystem, r.locked_version.as_str()),
            (Ecosystem::Npm, "3.1.0")
        );
        assert_eq!(r.matches, 1);

        // Installed version differing from the lock is not the locked source.
        write(&pkg.join("package.json"), "{\"version\":\"9.9.9\"}");
        let fx2 =
            dep_inspect(&fx.root, &fx.env, &fx.store, None, "@acme/kit", Some("zzz")).unwrap();
        assert_eq!(fx2.status, DepStatus::NotCachedLocally);

        let pn = fixture();
        write(
            &pn.root.join("pnpm-lock.yaml"),
            "lockfileVersion: '9.0'\npackages:\n  'left-pad@1.3.0':\n    resolution: {integrity: x}\n",
        );
        assert_eq!(
            resolve_locked_version(&pn.root, Ecosystem::Npm, "left-pad")
                .unwrap()
                .0,
            "1.3.0"
        );
    }

    #[test]
    fn python_uv_lock_and_venv() {
        let fx = fixture();
        write(
            &fx.root.join("uv.lock"),
            "version = 1\n\n[[package]]\nname = \"My-Lib\"\nversion = \"0.4.2\"\n",
        );
        let site = fx.root.join(".venv/lib/python3.12/site-packages");
        write(
            &site.join("my_lib-0.4.2.dist-info/top_level.txt"),
            "mylib\n",
        );
        write(
            &site.join("mylib/__init__.py"),
            "def compute(x):\n    return x * 3\n",
        );
        write(
            &site.join("my_lib-0.3.0.dist-info/top_level.txt"),
            "stale\n",
        );
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "my-lib",
            Some("compute"),
        )
        .unwrap();
        assert_eq!(
            (r.ecosystem, r.locked_version.as_str()),
            (Ecosystem::Python, "0.4.2")
        );
        assert_eq!(r.matches, 1);
        assert!(r.skeleton.contains("def compute(x)"));
    }

    #[test]
    fn nuget_lock_and_cache_dir() {
        let fx = fixture();
        write(
            &fx.root.join("packages.lock.json"),
            "{\"version\":1,\"dependencies\":{\"net8.0\":{\"Acme.Core\":{\"type\":\"Direct\",\"resolved\":\"1.2.3\"}}}}",
        );
        write(
            &fx.env.nuget_packages.join("acme.core/1.2.3/src/Calc.cs"),
            "namespace Acme { public class Calc { public int Twice(int x) { return x * 2; } } }\n",
        );
        write(
            &fx.env.nuget_packages.join("acme.core/1.0.0/src/Calc.cs"),
            "namespace Acme { public class Calc { public int Twice(int x) { return OLD; } } }\n",
        );
        let r = dep_inspect(
            &fx.root,
            &fx.env,
            &fx.store,
            None,
            "Acme.Core",
            Some("Twice"),
        )
        .unwrap();
        assert_eq!(
            (r.ecosystem, r.locked_version.as_str()),
            (Ecosystem::Nuget, "1.2.3")
        );
        assert_eq!(r.status, DepStatus::Found);
        let (_, body) = fx
            .store
            .get(r.expand_handle.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert!(!String::from_utf8(body).unwrap().contains("OLD"));
    }

    #[test]
    fn rejects_traversal_in_package_names() {
        let fx = fixture();
        assert!(dep_inspect(&fx.root, &fx.env, &fx.store, None, "../etc", None).is_err());
        assert!(dep_inspect(&fx.root, &fx.env, &fx.store, None, "a/b/c", None).is_err());
    }
}
