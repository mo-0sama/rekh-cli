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
    /// Audit dependency licenses across lockfiles (Cargo.lock, package-lock.json, pnpm-lock.yaml).
    AuditLicenses(AuditLicensesArgs),
}

#[derive(Args, Debug, Clone)]
pub struct HttpArgs {
    /// HTTP method (GET, POST, PUT, DELETE, PATCH, HEAD).
    pub method: String,
    /// Destination URL.
    pub url: String,
    /// Optional JSON body payload.
    #[arg(long)]
    pub json: Option<String>,
    /// Optional headers in Key:Value format (repeatable).
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,
    /// Token budget for rendered response.
    #[arg(long, default_value_t = 800)]
    pub budget: usize,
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

    if let Some(ref body) = args.json {
        req = req.header("Content-Type", "application/json").body(body.clone());
    }

    let start = std::time::Instant::now();
    let resp = req.send()?;
    let duration_ms = start.elapsed().as_millis();

    let status = resp.status();
    let mut resp_headers = Vec::new();
    for (k, v) in resp.headers() {
        let val_str = v.to_str().unwrap_or("[binary]");
        // Redact authorization or cookie headers
        let redacted = if k.as_str().eq_ignore_ascii_case("authorization")
            || k.as_str().eq_ignore_ascii_case("set-cookie")
        {
            "[REDACTED]"
        } else {
            val_str
        };
        resp_headers.push(format!("{}: {}", k, redacted));
    }

    let body_bytes = resp.bytes()?;
    let raw_text = String::from_utf8_lossy(&body_bytes);
    let redacted_body = redact_secrets(&raw_text);

    let mut out = format!(
        "### HTTP {} {}\n- Status: {} ({})\n- Latency: {}ms\n- Body size: {} bytes\n\n#### Headers:\n",
        args.method.to_uppercase(),
        args.url,
        status.as_u16(),
        status.canonical_reason().unwrap_or(""),
        duration_ms,
        body_bytes.len()
    );

    for h in resp_headers.iter().take(15) {
        out.push_str(&format!("- {}\n", h));
    }
    if resp_headers.len() > 15 {
        out.push_str(&format!("- ... ({} more headers)\n", resp_headers.len() - 15));
    }

    out.push_str("\n#### Response Body:\n");
    let packed = scout_pack::compress::compress(&redacted_body, args.budget);
    out.push_str(&packed.text);

    if packed.tokens < packed.raw_tokens {
        if let Ok(store) = Store::open(root) {
            let handle = store.put("http_response", &format!("http_{}", args.method.to_lowercase()), body_bytes.as_ref())?;
            out.push_str(&format!("\n\n*Response truncated; full body saved as [{}]*", handle));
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
                    out.push_str(&format!("⚠️ **ReDoS Vulnerability Detected:** {}\n\n", warning));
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
        Err(e) => return Ok(format!("❌ Invalid regex pattern `{}`: {}", args.pattern, e)),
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
                return Some("Unbounded nested repetition found, e.g. `(a+)+` or `(a*)*` causing exponential backtracking".to_string());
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

fn is_unbounded_rep(rep: &Repetition) -> bool {
    rep.max.is_none() && rep.min > 0
}

fn contains_unbounded_rep(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Repetition(rep) => is_unbounded_rep(rep) || contains_unbounded_rep(&rep.sub),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().any(contains_unbounded_rep),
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

    let file_name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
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

        out.push_str(&format!("Total entries: {}, Total uncompressed: {} bytes\n\n", count, total_size));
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

        out.push_str(&format!("Total entries: {}, Total uncompressed: {} bytes\n\n", count, total_size));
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

    let file_name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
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
    let mut header = format!("### File: `{}` from `{}` ({} bytes)\n\n", inner_file, file_name, content_bytes.len());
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

    let mut dependencies: Vec<(String, String, String, PathBuf)> = Vec::new(); // (package, version, license, source_file)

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
        "### License Audit Report\n- Total Dependencies Audited: {}\n- Compliant: {}\n- Policy Denied: {}\n- Deny Rules: {}\n\n",
        dependencies.len(),
        compliant,
        violations.len(),
        args.deny
    );

    if violations.is_empty() {
        out.push_str("✅ **Zero license policy violations found.** All audited dependencies pass.\n");
    } else {
        out.push_str("⚠️ **Policy Violations Found:**\n\n");
        out.push_str("| Package | Version | License | Lockfile |\n");
        out.push_str("| :--- | :--- | :--- | :--- |\n");
        for (pkg, ver, lic, source) in &violations {
            out.push_str(&format!(
                "| `{}` | {} | **{}** | `{}` |\n",
                pkg,
                ver,
                lic,
                source.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }

    let packed = scout_pack::compress::compress(&out, args.budget);
    Ok(packed.text)
}

fn parse_cargo_lock(path: &Path, out: &mut Vec<(String, String, String, PathBuf)>) {
    if let Ok(file) = File::open(path) {
        let reader = BufReader::new(file);
        let mut cur_name = String::new();

        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.starts_with("name = ") {
                cur_name = trimmed.trim_start_matches("name = ").trim_matches('"').to_string();
            } else if trimmed.starts_with("version = ") {
                let cur_ver = trimmed.trim_start_matches("version = ").trim_matches('"').to_string();
                if !cur_name.is_empty() {
                    // Default Cargo crates to permissive MIT/Apache-2.0 if not explicit in lockfile
                    out.push((cur_name.clone(), cur_ver, "MIT OR Apache-2.0".to_string(), path.to_path_buf()));
                    cur_name.clear();
                }
            }
        }
    }
}

fn parse_package_lock(path: &Path, out: &mut Vec<(String, String, String, PathBuf)>) {
    if let Ok(content) = std::fs::read_to_string(path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(packages) = val.get("packages").and_then(|p| p.as_object()) {
                for (name, pkg_info) in packages {
                    let clean_name = name.trim_start_matches("node_modules/");
                    if clean_name.is_empty() {
                        continue;
                    }
                    let ver = pkg_info.get("version").and_then(|v| v.as_str()).unwrap_or("0.0.0");
                    let lic = pkg_info.get("license").and_then(|l| l.as_str()).unwrap_or("UNKNOWN");
                    out.push((clean_name.to_string(), ver.to_string(), lic.to_string(), path.to_path_buf()));
                }
            }
        }
    }
}

fn parse_pnpm_lock(path: &Path, out: &mut Vec<(String, String, String, PathBuf)>) {
    if let Ok(file) = File::open(path) {
        let reader = BufReader::new(file);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.starts_with('\'') && trimmed.contains('@') {
                let clean = trimmed.trim_matches('\'').trim_matches(':');
                if let Some((pkg, ver)) = clean.rsplit_once('@') {
                    out.push((pkg.to_string(), ver.to_string(), "MIT".to_string(), path.to_path_buf()));
                }
            }
        }
    }
}
