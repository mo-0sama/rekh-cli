//! Standalone zero-script development utilities:
//! - HTTP client with header redaction and body preview/budgeting
//! - Regex tester with ReDoS nested quantifier detection and match preview
//! - Archive reader for zip/tar/tgz without disk extraction
//! - Dependency license auditor checking lockfiles against deny-lists

use anyhow::{anyhow, bail, Result};
use clap::{Args, Subcommand};
use flate2::read::GzDecoder;
use regex::Regex;
use regex_syntax::hir::{Hir, HirKind, Repetition};
use scout_pack::redactor::redact_secrets;
use scout_store::Store;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zip::ZipArchive;

#[derive(Subcommand, Debug, Clone)]
pub enum StandaloneAction {
    /// HTTP client with secret redaction and store persistence for large payloads.
    Http(HttpArgs),
    /// Regular expression tester with ReDoS nested repetition detection.
    #[command(subcommand)]
    Regex(RegexCmd),
    /// Inspect and read archive contents (.zip, .tar.gz, .tgz, .whl, .jar) in memory.
    #[command(subcommand)]
    Archive(ArchiveCmd),
    /// Audit dependency licenses across lockfiles (Cargo.lock, package-lock.json, pnpm-lock.yaml) and csproj PackageReferences.
    AuditLicenses(AuditLicensesArgs),
}

#[derive(Args, Debug, Clone)]
pub struct HttpArgs {
    /// HTTP method (GET, POST, PUT, DELETE, PATCH, HEAD).
    pub method: String,
    /// Destination URL.
    pub url: String,
    /// Optional JSON request body (sent with `Content-Type: application/json`).
    /// Named `--body` because `--json` is the global machine-readable-output flag.
    #[arg(long = "body", short = 'd')]
    pub body: Option<String>,
    /// Optional headers in Key:Value format (repeatable).
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,
    /// Token budget for rendered response.
    #[arg(long, default_value_t = 800)]
    pub budget: usize,
    /// For JSON responses print the inferred structure plus one sample instead of the raw body.
    #[arg(long)]
    pub shape: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum RegexCmd {
    /// Test a regular expression pattern against inputs.
    Test(RegexTestArgs),
}

#[derive(Args, Debug, Clone)]
pub struct RegexTestArgs {
    /// The regex pattern to test.
    pub pattern: String,
    /// Input strings to test against pattern.
    #[arg(required = true)]
    pub input: Vec<String>,
    /// Check pattern for polynomial/exponential ReDoS vulnerabilities.
    #[arg(long)]
    pub check_redos: bool,
}

#[derive(Subcommand, Debug, Clone)]
pub enum ArchiveCmd {
    /// List entries in archive file.
    List {
        path: PathBuf,
        #[arg(long, default_value_t = 500)]
        budget: usize,
    },
    /// Read inner file content directly from archive without extracting to disk.
    Read {
        path: PathBuf,
        inner_file: String,
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
}

#[derive(Args, Debug, Clone)]
pub struct AuditLicensesArgs {
    /// Comma-separated list of denied SPDX license identifiers (e.g. GPL-3.0,AGPL-3.0).
    #[arg(long, default_value = "GPL-3.0,AGPL-3.0")]
    pub deny: String,
    /// Token budget for report.
    #[arg(long, default_value_t = 600)]
    pub budget: usize,
}

// ==========================================
// 1. HTTP Command
// ==========================================

/// Header names whose values never reach output (requests or responses).
const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "x-csrf-token",
    "x-amz-security-token",
];

fn is_sensitive_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    SENSITIVE_HEADERS.contains(&lower.as_str())
        || lower.ends_with("-token")
        || lower.ends_with("-secret")
        || lower.ends_with("-api-key")
}

fn redact_header_value(name: &str, value: &str) -> String {
    if is_sensitive_header(name) {
        "[REDACTED]".to_string()
    } else {
        redact_secrets(value)
    }
}

pub fn execute_http(args: &HttpArgs, root: &Path) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;

    let method = match args.method.to_uppercase().as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "DELETE" => reqwest::Method::DELETE,
        "PATCH" => reqwest::Method::PATCH,
        "HEAD" => reqwest::Method::HEAD,
        other => bail!("Unsupported HTTP method: {other}"),
    };

    let mut req = client.request(method, &args.url);
    for h in &args.headers {
        if let Some((k, v)) = h.split_once(':') {
            req = req.header(k.trim(), v.trim());
        }
    }

    if let Some(ref body) = args.body {
        req = req
            .header("Content-Type", "application/json")
            .body(body.clone());
    }

    let start = std::time::Instant::now();
    let resp = req.send()?;
    let duration_ms = start.elapsed().as_millis();

    let status = resp.status();
    let mut resp_headers = Vec::new();
    for (k, v) in resp.headers() {
        let val_str = v.to_str().unwrap_or("[binary]");
        resp_headers.push(format!(
            "{}: {}",
            k,
            redact_header_value(k.as_str(), val_str)
        ));
    }

    let body_bytes = resp.bytes()?;
    let raw_text = String::from_utf8_lossy(&body_bytes);
    let redacted_body = redact_secrets(&raw_text);

    let mut out = format!(
        "### HTTP {} {}\n- Status: {} ({})\n- Latency: {}ms\n- Body size: {} bytes\n",
        args.method.to_uppercase(),
        args.url,
        status.as_u16(),
        status.canonical_reason().unwrap_or(""),
        duration_ms,
        body_bytes.len()
    );
    if !args.headers.is_empty() {
        out.push_str("\n#### Request Headers:\n");
        for h in &args.headers {
            if let Some((k, v)) = h.split_once(':') {
                out.push_str(&format!(
                    "- {}: {}\n",
                    k.trim(),
                    redact_header_value(k, v.trim())
                ));
            }
        }
    }
    out.push_str("\n#### Headers:\n");

    for h in resp_headers.iter().take(15) {
        out.push_str(&format!("- {}\n", h));
    }
    if resp_headers.len() > 15 {
        out.push_str(&format!(
            "- ... ({} more headers)\n",
            resp_headers.len() - 15
        ));
    }

    out.push_str("\n#### Response Body:\n");
    let shape_view = if args.shape {
        serde_json::from_str::<serde_json::Value>(&redacted_body)
            .ok()
            .map(|v| scout_data::shape::render_shape(&v, args.budget))
    } else {
        None
    };
    let packed = scout_pack::compress::compress(&redacted_body, args.budget);
    match shape_view {
        Some(shape) => out.push_str(&shape),
        None => out.push_str(&packed.text),
    }

    if packed.tokens < packed.raw_tokens {
        if let Ok(store) = Store::open(root) {
            let handle = store.put(
                "http_response",
                &format!("http_{}", args.method.to_lowercase()),
                body_bytes.as_ref(),
            )?;
            out.push_str(&format!(
                "\n\n*Response truncated; full body saved as [{}]*",
                handle
            ));
        }
    }

    Ok(out)
}

// ==========================================
// 2. Regex ReDoS & Tester
// ==========================================

pub fn execute_regex_test(args: &RegexTestArgs) -> Result<String> {
    let mut out = format!("### Regex Test: `{}`\n\n", args.pattern);

    if args.check_redos {
        let mut parser = regex_syntax::Parser::new();
        match parser.parse(&args.pattern) {
            Ok(hir) => {
                let redos_warning = detect_nested_repetition(&hir);
                if let Some(warning) = redos_warning {
                    out.push_str(&format!(
                        "⚠️ **ReDoS Vulnerability Detected:** {}\n\n",
                        warning
                    ));
                } else {
                    out.push_str("✅ **ReDoS Check:** No catastrophic backtracking detected.\n\n");
                }
            }
            Err(e) => {
                out.push_str(&format!("❌ **Regex Parse Error:** {}\n\n", e));
            }
        }
    }

    let re = match Regex::new(&args.pattern) {
        Ok(r) => r,
        Err(e) => {
            return Ok(format!(
                "❌ Invalid regex pattern `{}`: {}",
                args.pattern, e
            ))
        }
    };

    let capture_names: Vec<Option<&str>> = re.capture_names().collect();
    out.push_str("| Input | Matched | Captures |\n");
    out.push_str("| :--- | :--- | :--- |\n");

    for input in &args.input {
        if let Some(caps) = re.captures(input) {
            let mut cap_parts = Vec::new();
            for (i, name) in capture_names.iter().enumerate().skip(1) {
                if let Some(m) = caps.get(i) {
                    if let Some(n) = name {
                        cap_parts.push(format!("`{}`: \"{}\"", n, m.as_str()));
                    } else {
                        cap_parts.push(format!("${}: \"{}\"", i, m.as_str()));
                    }
                }
            }
            out.push_str(&format!(
                "| `{}` | ✅ Yes | {} |\n",
                input,
                if cap_parts.is_empty() {
                    "None".to_string()
                } else {
                    cap_parts.join(", ")
                }
            ));
        } else {
            out.push_str(&format!("| `{}` | ❌ No | - |\n", input));
        }
    }

    Ok(out)
}

fn detect_nested_repetition(hir: &Hir) -> Option<String> {
    match hir.kind() {
        HirKind::Repetition(outer_rep) => {
            if is_unbounded_rep(outer_rep) && contains_unbounded_rep(&outer_rep.sub) {
                return Some("Unbounded nested repetition found, e.g. `(a+)+`, `(a*)*` or `(.*)*` causing exponential backtracking".to_string());
            }
            if is_unbounded_rep(outer_rep) && has_overlapping_alternation(&outer_rep.sub) {
                return Some("Repeated alternation with overlapping branches, e.g. `(a|aa)+`, causing exponential backtracking".to_string());
            }
            detect_nested_repetition(&outer_rep.sub)
        }
        HirKind::Concat(subs) => {
            for sub in subs {
                if let Some(w) = detect_nested_repetition(sub) {
                    return Some(w);
                }
            }
            None
        }
        HirKind::Alternation(subs) => {
            for sub in subs {
                if let Some(w) = detect_nested_repetition(sub) {
                    return Some(w);
                }
            }
            None
        }
        HirKind::Capture(cap) => detect_nested_repetition(&cap.sub),
        _ => None,
    }
}

/// `x*`, `x+` and `x{n,}` are all unbounded; the minimum is irrelevant for backtracking blow-up.
fn is_unbounded_rep(rep: &Repetition) -> bool {
    rep.max.is_none()
}

fn literal_bytes(hir: &Hir) -> Option<Vec<u8>> {
    match hir.kind() {
        HirKind::Literal(l) => Some(l.0.to_vec()),
        HirKind::Capture(c) => literal_bytes(&c.sub),
        HirKind::Concat(subs) => {
            let mut out = Vec::new();
            for s in subs {
                out.extend(literal_bytes(s)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// True for alternations (under captures) where two literal branches share a prefix,
/// so the same input can be consumed in several ways per repetition.
fn has_overlapping_alternation(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Capture(c) => has_overlapping_alternation(&c.sub),
        HirKind::Alternation(subs) => {
            let lits: Vec<Vec<u8>> = subs.iter().filter_map(literal_bytes).collect();
            lits.iter().enumerate().any(|(i, a)| {
                lits.iter()
                    .skip(i + 1)
                    .any(|b| a.starts_with(b) || b.starts_with(a))
            })
        }
        _ => false,
    }
}

fn contains_unbounded_rep(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Repetition(rep) => is_unbounded_rep(rep) || contains_unbounded_rep(&rep.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => {
            subs.iter().any(contains_unbounded_rep)
        }
        HirKind::Capture(cap) => contains_unbounded_rep(&cap.sub),
        _ => false,
    }
}

// ==========================================
// 3. In-Memory Archive Reader
// ==========================================

pub fn execute_archive_list(path: &Path, budget: usize) -> Result<String> {
    if !path.exists() {
        bail!("Archive file not found: {}", path.display());
    }

    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let is_tar_gz = file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz");

    let mut out = format!("### Archive Contents: `{}`\n\n", file_name);

    if is_tar_gz {
        let f = File::open(path)?;
        let gz = GzDecoder::new(f);
        let mut tar = tar::Archive::new(gz);
        let mut count = 0;
        let mut total_size: u64 = 0;
        let mut entries = Vec::new();

        for entry in tar.entries()? {
            let entry = entry?;
            let path = entry.path()?.to_string_lossy().to_string();
            let size = entry.size();
            total_size += size;
            count += 1;
            entries.push(format!("- `{}` ({} bytes)", path, size));
        }

        out.push_str(&format!(
            "Total entries: {}, Total uncompressed: {} bytes\n\n",
            count, total_size
        ));
        for e in entries.iter().take(100) {
            out.push_str(&format!("{}\n", e));
        }
        if entries.len() > 100 {
            out.push_str(&format!("... and {} more entries\n", entries.len() - 100));
        }
    } else {
        // ZipArchive (.zip, .jar, .whl, .nupkg)
        let f = File::open(path)?;
        let mut zip = ZipArchive::new(f)?;
        let count = zip.len();
        let mut total_size: u64 = 0;
        let mut entries = Vec::new();

        for i in 0..count {
            let file = zip.by_index(i)?;
            let size = file.size();
            total_size += size;
            entries.push(format!("- `{}` ({} bytes)", file.name(), size));
        }

        out.push_str(&format!(
            "Total entries: {}, Total uncompressed: {} bytes\n\n",
            count, total_size
        ));
        for e in entries.iter().take(100) {
            out.push_str(&format!("{}\n", e));
        }
        if entries.len() > 100 {
            out.push_str(&format!("... and {} more entries\n", entries.len() - 100));
        }
    }

    let packed = scout_pack::compress::compress(&out, budget);
    Ok(packed.text)
}

pub fn execute_archive_read(path: &Path, inner_file: &str, budget: usize) -> Result<String> {
    if !path.exists() {
        bail!("Archive file not found: {}", path.display());
    }

    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let is_tar_gz = file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz");

    let content_bytes = if is_tar_gz {
        let f = File::open(path)?;
        let gz = GzDecoder::new(f);
        let mut tar = tar::Archive::new(gz);
        let mut matched = None;

        for entry in tar.entries()? {
            let mut entry = entry?;
            let p = entry.path()?.to_string_lossy().to_string();
            if p == inner_file || p.ends_with(inner_file) {
                let mut buf = Vec::new();
                entry.read_to_end(&mut buf)?;
                matched = Some(buf);
                break;
            }
        }
        matched.ok_or_else(|| anyhow!("Inner file '{}' not found in archive", inner_file))?
    } else {
        let f = File::open(path)?;
        let mut zip = ZipArchive::new(f)?;
        let mut matched = None;

        for i in 0..zip.len() {
            let mut file = zip.by_index(i)?;
            if file.name() == inner_file || file.name().ends_with(inner_file) {
                let mut buf = Vec::new();
                file.read_to_end(&mut buf)?;
                matched = Some(buf);
                break;
            }
        }
        matched.ok_or_else(|| anyhow!("Inner file '{}' not found in zip archive", inner_file))?
    };

    let text = String::from_utf8_lossy(&content_bytes);
    let redacted = redact_secrets(&text);
    let mut header = format!(
        "### File: `{}` from `{}` ({} bytes)\n\n",
        inner_file,
        file_name,
        content_bytes.len()
    );
    let packed = scout_pack::compress::compress(&redacted, budget);
    header.push_str(&packed.text);
    Ok(header)
}

// ==========================================
// 4. Audit Licenses Command
// ==========================================

pub fn execute_audit_licenses(root: &Path, args: &AuditLicensesArgs) -> Result<String> {
    let denied_list: HashSet<String> = args
        .deny
        .split(',')
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut dependencies: Vec<DepRow> = Vec::new(); // (package, version, license, source_file)

    // A. Cargo.lock
    let cargo_lock = root.join("Cargo.lock");
    if cargo_lock.exists() {
        parse_cargo_lock(&cargo_lock, &mut dependencies);
    }

    // B. package-lock.json
    let package_lock = root.join("package-lock.json");
    if package_lock.exists() {
        parse_package_lock(&package_lock, &mut dependencies);
    }

    // C. pnpm-lock.yaml
    let pnpm_lock = root.join("pnpm-lock.yaml");
    if pnpm_lock.exists() {
        parse_pnpm_lock(&pnpm_lock, &mut dependencies);
    }

    // D. NuGet PackageReference entries in *.csproj / *.fsproj
    parse_csproj_packages(root, &mut dependencies);

    let mut violations = Vec::new();
    let mut compliant = 0;

    for (pkg, ver, lic, source) in &dependencies {
        let upper_lic = lic.to_uppercase();
        let is_denied = denied_list.iter().any(|d| upper_lic.contains(d));
        if is_denied {
            violations.push((pkg.clone(), ver.clone(), lic.clone(), source.clone()));
        } else {
            compliant += 1;
        }
    }

    let mut out = format!(
        "### License Audit Report\n- Total Dependencies Audited: {}\n- Compliant: {}\n- Policy Denied: {}\n- License Unknown: {}\n- Deny Rules: {}\n\n",
        dependencies.len(),
        compliant,
        violations.len(),
        dependencies.iter().filter(|d| d.2 == "UNKNOWN").count(),
        args.deny
    );

    if violations.is_empty() {
        out.push_str(
            "✅ **Zero license policy violations found.** All audited dependencies pass.\n",
        );
        return Ok(out);
    }

    // Rows are individually meaningful, so truncate to the budget instead of letting the
    // log compressor cluster them into templates.
    out.push_str("⚠️ **Policy Violations Found:**\n\n");
    out.push_str("| Package | Version | License | Lockfile |\n");
    out.push_str("| :--- | :--- | :--- | :--- |\n");
    let mut used = scout_pack::tokens::count(&out);
    for (i, (pkg, ver, lic, source)) in violations.iter().enumerate() {
        let row = format!(
            "| `{}` | {} | **{}** | `{}` |\n",
            pkg,
            ver,
            lic,
            source.file_name().unwrap_or_default().to_string_lossy()
        );
        let cost = scout_pack::tokens::count(&row);
        if used + cost > args.budget {
            out.push_str(&format!(
                "| ... | {} more violations elided | | |\n",
                violations.len() - i
            ));
            break;
        }
        used += cost;
        out.push_str(&row);
    }
    Ok(out)
}

type DepRow = (String, String, String, PathBuf);

fn parse_cargo_lock(path: &Path, out: &mut Vec<DepRow>) {
    let root = path.parent().unwrap_or(Path::new("."));
    // Authoritative licenses come from `cargo metadata` (reads each crate's manifest).
    let licenses = cargo_metadata_licenses(root);
    let Ok(file) = File::open(path) else { return };
    let reader = BufReader::new(file);
    let mut cur_name = String::new();
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.starts_with("name = ") {
            cur_name = trimmed
                .trim_start_matches("name = ")
                .trim_matches('"')
                .to_string();
        } else if trimmed.starts_with("version = ") && !cur_name.is_empty() {
            let ver = trimmed
                .trim_start_matches("version = ")
                .trim_matches('"')
                .to_string();
            let lic = licenses
                .get(&(cur_name.clone(), ver.clone()))
                .cloned()
                .unwrap_or_else(|| "UNKNOWN".to_string());
            out.push((cur_name.clone(), ver, lic, path.to_path_buf()));
            cur_name.clear();
        }
    }
}

fn cargo_metadata_licenses(root: &Path) -> std::collections::HashMap<(String, String), String> {
    let mut map = std::collections::HashMap::new();
    let Ok(output) = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return map;
    };
    if !output.status.success() {
        return map;
    }
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
        for p in v
            .get("packages")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
        {
            let (Some(n), Some(ver)) = (
                p.get("name").and_then(|x| x.as_str()),
                p.get("version").and_then(|x| x.as_str()),
            ) else {
                continue;
            };
            let lic = p
                .get("license")
                .and_then(|x| x.as_str())
                .map(str::to_string)
                .or_else(|| {
                    p.get("license_file")
                        .and_then(|x| x.as_str())
                        .map(|f| format!("SEE LICENSE FILE ({f})"))
                })
                .unwrap_or_else(|| "UNKNOWN".to_string());
            map.insert((n.to_string(), ver.to_string()), lic);
        }
    }
    map
}

/// Reads `license` from `node_modules/<pkg>/package.json` when the lockfile does not record it.
fn node_modules_license(lock_dir: &Path, pkg: &str) -> Option<String> {
    let text =
        std::fs::read_to_string(lock_dir.join("node_modules").join(pkg).join("package.json"))
            .ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    match v.get("license") {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(o) => o.get("type").and_then(|t| t.as_str()).map(str::to_string),
        None => v
            .get("licenses")
            .and_then(|l| l.as_array())
            .and_then(|a| a.first())
            .and_then(|l| l.get("type"))
            .and_then(|t| t.as_str())
            .map(str::to_string),
    }
}

fn parse_package_lock(path: &Path, out: &mut Vec<DepRow>) {
    let lock_dir = path.parent().unwrap_or(Path::new("."));
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) else {
        return;
    };
    let Some(packages) = val.get("packages").and_then(|p| p.as_object()) else {
        return;
    };
    for (name, pkg_info) in packages {
        let clean_name = name.rsplit("node_modules/").next().unwrap_or(name);
        if clean_name.is_empty() {
            continue;
        }
        let ver = pkg_info
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("0.0.0");
        let lic = pkg_info
            .get("license")
            .and_then(|l| l.as_str())
            .map(str::to_string)
            .or_else(|| node_modules_license(lock_dir, clean_name))
            .unwrap_or_else(|| "UNKNOWN".to_string());
        out.push((
            clean_name.to_string(),
            ver.to_string(),
            lic,
            path.to_path_buf(),
        ));
    }
}

fn parse_pnpm_lock(path: &Path, out: &mut Vec<DepRow>) {
    let lock_dir = path.parent().unwrap_or(Path::new("."));
    let Ok(file) = File::open(path) else { return };
    let mut in_packages = false;
    let mut seen = HashSet::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if !line.starts_with(' ') && !line.trim().is_empty() {
            in_packages = line.starts_with("packages:");
            continue;
        }
        // Package keys sit at two-space indent: `  /pkg@1.0.0:` (v6) or `  pkg@1.0.0:` / `  '@scope/pkg@1.0.0':`.
        if !in_packages || !line.starts_with("  ") || line.starts_with("   ") {
            continue;
        }
        let key = line
            .trim()
            .trim_end_matches(':')
            .trim_matches('\'')
            .trim_start_matches('/');
        let key = key.split('(').next().unwrap_or(key);
        if let Some((pkg, ver)) = key.rsplit_once('@') {
            if pkg.is_empty() || !seen.insert((pkg.to_string(), ver.to_string())) {
                continue;
            }
            let lic = node_modules_license(lock_dir, pkg).unwrap_or_else(|| "UNKNOWN".to_string());
            out.push((pkg.to_string(), ver.to_string(), lic, path.to_path_buf()));
        }
    }
}

/// `<PackageReference Include="X" Version="Y" />` across all csproj files, with the license
/// taken from the restored NuGet package's `.nuspec` when available.
fn parse_csproj_packages(root: &Path, out: &mut Vec<DepRow>) {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"<PackageReference\s+[^>]*?Include="([^"]+)"[^>]*?Version="([^"]+)""#)
            .expect("valid regex literal")
    });
    let nuget_root = std::env::var_os("NUGET_PACKAGES")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".nuget").join("packages"))
        });

    fn walk(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
        if depth > 6 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if !matches!(
                    name.as_str(),
                    ".git" | "node_modules" | "target" | "bin" | "obj" | ".rekh" | ".scout"
                ) {
                    walk(&p, depth + 1, files);
                }
            } else if name.ends_with(".csproj") || name.ends_with(".fsproj") {
                files.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, 0, &mut files);
    files.sort();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        for c in re.captures_iter(&text) {
            let (id, ver) = (c[1].to_string(), c[2].to_string());
            let lic = nuget_root
                .as_ref()
                .and_then(|r| nuspec_license(r, &id, &ver))
                .unwrap_or_else(|| "UNKNOWN".to_string());
            out.push((id, ver, lic, f.clone()));
        }
    }
}

fn nuspec_license(nuget_root: &Path, id: &str, ver: &str) -> Option<String> {
    let lower = id.to_lowercase();
    let spec = nuget_root
        .join(&lower)
        .join(ver)
        .join(format!("{lower}.nuspec"));
    let text = std::fs::read_to_string(spec).ok()?;
    let re = Regex::new(r"<license[^>]*>([^<]+)</license>").ok()?;
    if let Some(c) = re.captures(&text) {
        return Some(c[1].trim().to_string());
    }
    let re = Regex::new(r"<licenseUrl>([^<]+)</licenseUrl>").ok()?;
    re.captures(&text).map(|c| c[1].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redos(p: &str) -> bool {
        let hir = regex_syntax::Parser::new().parse(p).unwrap();
        detect_nested_repetition(&hir).is_some()
    }

    #[test]
    fn redos_detects_nested_and_overlapping_alternation() {
        for p in ["(a+)+", "(a*)*", "(.*)*", "(a|aa)+", "(ab|a)*x", "(x+x+)+y"] {
            assert!(redos(p), "{p} should be flagged");
        }
        for p in [
            "a*b*",
            "(ab)+",
            "(a|b)+",
            "\\d{3}-\\d{4}",
            "(a+)?",
            "[a-z]+@[a-z]+",
        ] {
            assert!(!redos(p), "{p} should be clean");
        }
    }

    #[test]
    fn sensitive_headers_are_redacted() {
        for h in [
            "Cookie",
            "X-Api-Key",
            "authorization",
            "Set-Cookie",
            "X-Auth-Token",
            "x-custom-secret",
        ] {
            assert_eq!(redact_header_value(h, "abc123"), "[REDACTED]", "{h}");
        }
        assert_eq!(
            redact_header_value("Content-Type", "text/html"),
            "text/html"
        );
    }

    #[test]
    fn package_lock_reads_real_license_and_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("package-lock.json");
        std::fs::write(
            &lock,
            r#"{"packages":{"":{},"node_modules/gpl-thing":{"version":"1.0.0","license":"GPL-3.0"},"node_modules/mystery":{"version":"2.0.0"}}}"#,
        )
        .unwrap();
        let mut rows = Vec::new();
        parse_package_lock(&lock, &mut rows);
        rows.sort();
        assert!(rows.iter().any(|r| r.0 == "gpl-thing" && r.2 == "GPL-3.0"));
        assert!(rows.iter().any(|r| r.0 == "mystery" && r.2 == "UNKNOWN"));
    }

    #[test]
    fn pnpm_lock_and_node_modules_license() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("pnpm-lock.yaml");
        std::fs::write(
            &lock,
            "lockfileVersion: '9.0'\n\npackages:\n\n  left-pad@1.3.0:\n    resolution: {integrity: x}\n\n  '@scope/pkg@2.0.0':\n    resolution: {integrity: y}\n",
        )
        .unwrap();
        let nm = dir.path().join("node_modules/left-pad");
        std::fs::create_dir_all(&nm).unwrap();
        std::fs::write(nm.join("package.json"), r#"{"license":"WTFPL"}"#).unwrap();
        let mut rows = Vec::new();
        parse_pnpm_lock(&lock, &mut rows);
        assert!(rows.iter().any(|r| r.0 == "left-pad" && r.2 == "WTFPL"));
        assert!(rows.iter().any(|r| r.0 == "@scope/pkg" && r.2 == "UNKNOWN"));
    }

    #[test]
    fn csproj_package_references_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.csproj"),
            r#"<Project><ItemGroup><PackageReference Include="Newtonsoft.Json" Version="13.0.3" /></ItemGroup></Project>"#,
        )
        .unwrap();
        let mut rows = Vec::new();
        parse_csproj_packages(dir.path(), &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "Newtonsoft.Json");
    }

    #[test]
    fn audit_flags_denied_license() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package-lock.json"),
            r#"{"packages":{"node_modules/evil":{"version":"1.0.0","license":"AGPL-3.0-only"}}}"#,
        )
        .unwrap();
        let report = execute_audit_licenses(
            dir.path(),
            &AuditLicensesArgs {
                deny: "GPL-3.0,AGPL-3.0".into(),
                budget: 600,
            },
        )
        .unwrap();
        assert!(report.contains("evil"), "{report}");
        assert!(report.contains("Policy Denied: 1"), "{report}");
    }
}
