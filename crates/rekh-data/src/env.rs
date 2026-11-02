//! Environment variable and configuration drift auditor.
//!
//! Extracts AST environment reads across 5 languages, parses `.env*` and config files
//! (extracting keys only, zero secret leakage), and alerts on missing required keys.

use anyhow::Result;
use ignore::WalkBuilder;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvRead {
    pub key: String,
    pub file: String,
    pub line: usize,
    pub language: Lang,
    pub strictly_required: bool,
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EnvDriftReport {
    pub missing_required: Vec<EnvRead>,
    pub missing_from_example: Vec<String>,
    pub zombie_keys: Vec<String>,
    pub git_unignored_env_files: Vec<String>,
    pub total_reads: usize,
    pub total_keys_defined: usize,
}

impl EnvDriftReport {
    pub fn render(&self, budget: usize) -> String {
        if self.missing_required.is_empty()
            && self.missing_from_example.is_empty()
            && self.git_unignored_env_files.is_empty()
        {
            return format!(
                "✅ Environment Drift: {} AST reads verified against {} config keys. Zero drift detected.",
                self.total_reads, self.total_keys_defined
            );
        }

        let mut lines = Vec::new();
        lines.push(format!(
            "## ⚙️ Environment Drift Auditor ({} AST reads, {} keys defined)",
            self.total_reads, self.total_keys_defined
        ));

        let mut rem_budget = budget.saturating_sub(40);

        for unignored in &self.git_unignored_env_files {
            let item = format!(
                "- 🚨 Security Alert: `{}` exists but is NOT listed in `.gitignore`!",
                unignored
            );
            rem_budget = rem_budget.saturating_sub(scout_pack::tokens::count(&item) + 2);
            lines.push(item);
        }

        for mr in &self.missing_required {
            let item = format!(
                "- ❌ Missing Required Key: `{}` read at `{}:{}` (App will crash on startup if unset)",
                mr.key, mr.file, mr.line
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                lines.push("  ... [additional missing keys truncated]".to_string());
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }

        for me in &self.missing_from_example {
            let item = format!(
                "- ⚠️ Missing from Example: `{}` read in code but missing from `.env.example`",
                me
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }

        lines.join("\n")
    }
}

/// Audit workspace for environment variable and configuration drift.
pub fn check_env_drift(root: &Path) -> Result<EnvDriftReport> {
    // 1. Collect all defined keys from .env* and config files (KEYS ONLY, NO VALUES)
    let mut local_env_keys: HashSet<String> = HashSet::new();
    let mut example_env_keys: HashSet<String> = HashSet::new();
    let mut unignored_env_files: Vec<String> = Vec::new();

    let gitignore_path = root.join(".gitignore");
    let gitignore_content = fs::read_to_string(&gitignore_path).unwrap_or_default();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(false) // Inspect .env files even if ignored
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file_name = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
            if file_name.starts_with("docker-compose") || file_name.starts_with("compose.") {
                if let Ok(content) = fs::read_to_string(path) {
                    local_env_keys.extend(compose_env_keys(&content));
                }
            } else if file_name.starts_with("appsettings") && file_name.ends_with(".json") {
                if let Ok(content) = fs::read_to_string(path) {
                    local_env_keys.extend(appsettings_keys(&content));
                }
            }
            if file_name.starts_with(".env") {
                let rel_path = path
                    .strip_prefix(root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .to_string();

                // Check git security hygiene
                if (file_name == ".env" || file_name == ".env.local")
                    && !gitignore_content.contains(".env")
                {
                    unignored_env_files.push(rel_path.clone());
                }

                // Extract keys
                if let Ok(content) = fs::read_to_string(path) {
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || trimmed.starts_with('#') {
                            continue;
                        }
                        if let Some((key, _)) = trimmed.split_once('=') {
                            let clean_key = key.trim().to_string();
                            if !clean_key.is_empty() {
                                if file_name.contains("example")
                                    || file_name.contains("sample")
                                    || file_name.contains("template")
                                {
                                    example_env_keys.insert(clean_key);
                                } else {
                                    local_env_keys.insert(clean_key);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Extract AST environment reads across workspace files
    let mut ast_reads: Vec<EnvRead> = Vec::new();
    let code_walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in code_walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lang = Lang::from_path(path);
            if scout_code::get_language(lang).is_some() {
                if let Ok(content) = fs::read_to_string(path) {
                    let rel_path = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    extract_env_reads_from_source(&content, lang, &rel_path, &mut ast_reads);
                }
            }
        }
    }

    // 3. Classify drift
    let mut missing_required = Vec::new();
    let mut missing_from_example = Vec::new();
    let mut read_keys: HashSet<String> = HashSet::new();

    for read in &ast_reads {
        read_keys.insert(read.key.clone());

        let exists_in_local = local_env_keys.contains(&read.key);
        let exists_in_example = example_env_keys.contains(&read.key);

        if read.strictly_required && !exists_in_local && !exists_in_example {
            missing_required.push(read.clone());
        }

        if !exists_in_example
            && !example_env_keys.is_empty()
            && !missing_from_example.contains(&read.key)
        {
            missing_from_example.push(read.key.clone());
        }
    }

    // Zombie keys: defined in .env but never read in AST
    let mut zombie_keys = Vec::new();
    for k in &local_env_keys {
        if !read_keys.contains(k) && !k.starts_with("SCOUT_") && !k.starts_with("REKH_") {
            zombie_keys.push(k.clone());
        }
    }

    let total_keys_defined = local_env_keys.len() + example_env_keys.len();

    Ok(EnvDriftReport {
        missing_required,
        missing_from_example,
        zombie_keys,
        git_unignored_env_files: unignored_env_files,
        total_reads: ast_reads.len(),
        total_keys_defined,
    })
}

/// Keys (not values) from `services.*.environment` of a compose file (map or `KEY=val` list).
fn compose_env_keys(content: &str) -> HashSet<String> {
    use yaml_rust2::{Yaml, YamlLoader};
    let mut keys = HashSet::new();
    let Ok(docs) = YamlLoader::load_from_str(content) else {
        return keys;
    };
    for doc in docs {
        let Yaml::Hash(top) = doc else { continue };
        let Some(Yaml::Hash(services)) = top.get(&Yaml::String("services".into())) else {
            continue;
        };
        for (_, svc) in services {
            let Yaml::Hash(svc) = svc else { continue };
            match svc.get(&Yaml::String("environment".into())) {
                Some(Yaml::Hash(m)) => {
                    for (k, _) in m {
                        if let Yaml::String(k) = k {
                            keys.insert(k.clone());
                        }
                    }
                }
                Some(Yaml::Array(items)) => {
                    for it in items {
                        if let Yaml::String(item) = it {
                            let key = item.split('=').next().unwrap_or("").trim();
                            if !key.is_empty() {
                                keys.insert(key.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    keys
}

/// Flattened `A:B:C` key paths of an `appsettings*.json`, plus the `A__B__C` env-var spelling.
fn appsettings_keys(content: &str) -> HashSet<String> {
    fn walk(v: &serde_json::Value, prefix: &str, out: &mut HashSet<String>) {
        if let serde_json::Value::Object(m) = v {
            for (k, child) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}:{k}")
                };
                out.insert(path.clone());
                out.insert(path.replace(':', "__"));
                walk(child, &path, out);
            }
        }
    }
    let mut keys = HashSet::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(content) {
        walk(&v, "", &mut keys);
    }
    keys
}

fn extract_env_reads_from_source(
    content: &str,
    lang: Lang,
    file_path: &str,
    out: &mut Vec<EnvRead>,
) {
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(content.match_indices('\n').map(|(i, _)| i + 1))
        .collect();

    let get_line_num = |byte_idx: usize| -> usize {
        match line_starts.binary_search(&byte_idx) {
            Ok(idx) => idx + 1,
            Err(idx) => idx,
        }
    };

    match lang {
        Lang::Rust => {
            // Match multiline and single-line env::var and env!
            let var_regex = regex::Regex::new(r#"(?s)(?:std::)?env::var\s*\(\s*"([^"]+)"\s*\)(?:\s*\.\s*(unwrap|expect|unwrap_or)\b)?"#).expect("valid regex literal");
            for cap in var_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());
                let modifier = cap.get(2).map(|m| m.as_str());
                let strictly_required = modifier == Some("unwrap") || modifier == Some("expect");
                let fallback = if modifier == Some("unwrap_or") {
                    Some("default".to_string())
                } else {
                    None
                };

                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required,
                    fallback,
                });
            }

            let macro_regex = regex::Regex::new(r#"(?s)env!\s*\(\s*"([^"]+)"\s*\)"#)
                .expect("valid regex literal");
            for cap in macro_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());

                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required: true,
                    fallback: None,
                });
            }
        }
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            // 1. Destructuring: const { A, B } = process.env;
            let destructure_regex =
                regex::Regex::new(r#"(?s)const\s*\{\s*([^}]+)\s*\}\s*=\s*process\.env"#)
                    .expect("valid regex literal");
            for cap in destructure_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let line_num = get_line_num(m.start());
                let keys_raw = &cap[1];
                for key_part in keys_raw.split(',') {
                    let key = key_part.split(':').next().unwrap_or("").trim();
                    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        out.push(EnvRead {
                            key: key.to_string(),
                            file: file_path.to_string(),
                            line: line_num,
                            language: lang,
                            strictly_required: false,
                            fallback: None,
                        });
                    }
                }
            }

            // Vite-style: import.meta.env.KEY or import.meta.env["KEY"]
            let meta_regex =
                regex::Regex::new(r#"import\.meta\.env(?:\.([a-zA-Z0-9_]+)|\["([^"]+)"\])"#)
                    .expect("valid regex literal");
            for cap in meta_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap
                    .get(1)
                    .or_else(|| cap.get(2))
                    .map(|k| k.as_str().to_string())
                    .unwrap_or_default();
                // MODE/DEV/PROD/SSR/BASE_URL are built into Vite, not user-defined.
                if !key.is_empty()
                    && !matches!(key.as_str(), "MODE" | "DEV" | "PROD" | "SSR" | "BASE_URL")
                {
                    out.push(EnvRead {
                        key,
                        file: file_path.to_string(),
                        line: get_line_num(m.start()),
                        language: lang,
                        strictly_required: false,
                        fallback: None,
                    });
                }
            }

            // 2. Direct property reads: process.env.KEY or process.env["KEY"]
            let direct_regex =
                regex::Regex::new(r#"process\.env(?:\.([a-zA-Z0-9_]+)|\["([^"]+)"\])(!)?"#)
                    .expect("valid regex literal");
            for cap in direct_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap
                    .get(1)
                    .or_else(|| cap.get(2))
                    .map(|k| k.as_str().to_string())
                    .unwrap_or_default();
                if !key.is_empty() {
                    let line_num = get_line_num(m.start());
                    let strictly_required = cap.get(3).is_some();

                    out.push(EnvRead {
                        key,
                        file: file_path.to_string(),
                        line: line_num,
                        language: lang,
                        strictly_required,
                        fallback: None,
                    });
                }
            }
        }
        Lang::CSharp => {
            // IConfiguration lookups: configuration["A:B"], _config.GetValue<T>("A:B"), GetSection("A")
            let cfg_regex = regex::Regex::new(
                r#"(?i)\b\w*config\w*(?:\s*\[\s*"([^"]+)"\s*\]|\s*\.\s*(?:GetValue<[^>]+>|GetSection|GetConnectionString)\s*\(\s*"([^"]+)")"#,
            )
            .unwrap();
            for cap in cfg_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap
                    .get(1)
                    .or_else(|| cap.get(2))
                    .map(|k| k.as_str().to_string())
                    .unwrap_or_default();
                if !key.is_empty() {
                    out.push(EnvRead {
                        key,
                        file: file_path.to_string(),
                        line: get_line_num(m.start()),
                        language: lang,
                        strictly_required: false,
                        fallback: None,
                    });
                }
            }
            let cs_regex =
                regex::Regex::new(r#"Environment\.GetEnvironmentVariable\s*\(\s*"([^"]+)"\s*\)"#)
                    .expect("valid regex literal");
            for cap in cs_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());
                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required: false,
                    fallback: None,
                });
            }
        }
        Lang::Python => {
            let py_env_regex =
                regex::Regex::new(r#"os\.environ\["([^"]+)"\]"#).expect("valid regex literal");
            for cap in py_env_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());
                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required: true,
                    fallback: None,
                });
            }
            let py_get_regex = regex::Regex::new(
                r#"os\.(?:getenv|environ\.get)\s*\(\s*["']([^"']+)["']\s*(?:,[^)]*)?\)"#,
            )
            .unwrap();
            for cap in py_get_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());
                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required: false,
                    fallback: None,
                });
            }
        }
        Lang::Go => {
            let go_regex = regex::Regex::new(r#"os\.Getenv\s*\(\s*"([^"]+)"\s*\)"#)
                .expect("valid regex literal");
            for cap in go_regex.captures_iter(content) {
                let m = cap.get(0).unwrap();
                let key = cap[1].to_string();
                let line_num = get_line_num(m.start());
                out.push(EnvRead {
                    key,
                    file: file_path.to_string(),
                    line: line_num,
                    language: lang,
                    strictly_required: false,
                    fallback: None,
                });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_env_reads_rust() {
        let code = r#"
fn init() {
    let key = std::env::var("DATABASE_URL").unwrap();
    let port = std::env::var("PORT").unwrap_or("8080".to_string());
}
"#;
        let mut reads = Vec::new();
        extract_env_reads_from_source(code, Lang::Rust, "src/main.rs", &mut reads);
        assert_eq!(reads.len(), 2);
        assert_eq!(reads[0].key, "DATABASE_URL");
        assert!(reads[0].strictly_required);
        assert_eq!(reads[1].key, "PORT");
        assert!(!reads[1].strictly_required);
    }

    #[test]
    fn test_check_env_drift_flags_missing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let env_file = dir.path().join(".env.example");
        std::fs::write(&env_file, "DATABASE_URL=postgres://...\n").unwrap();

        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let code_file = src_dir.join("main.rs");
        let code = r#"
fn main() {
    let _db = std::env::var("DATABASE_URL").unwrap();
    let _secret = std::env::var("SECRET_TOKEN").unwrap();
}
"#;
        std::fs::write(&code_file, code).unwrap();

        let report = check_env_drift(dir.path()).unwrap();
        assert_eq!(report.total_keys_defined, 1);
        assert!(report
            .missing_required
            .iter()
            .any(|m| m.key == "SECRET_TOKEN"));
    }

    #[test]
    fn test_extract_env_multiline_and_destructuring() {
        let rust_code = r#"
fn load_config() {
    let _key = std::env::var(
        "DATABASE_URL"
    ).unwrap();
}
"#;
        let mut reads = Vec::new();
        extract_env_reads_from_source(rust_code, Lang::Rust, "src/main.rs", &mut reads);
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].key, "DATABASE_URL");
        assert!(reads[0].strictly_required);

        let ts_code = r#"
const { JWT_SECRET, REDIS_HOST } = process.env;
const mode = process.env.NODE_ENV;
const requiredApiKey = process.env.API_KEY!;
"#;
        let mut ts_reads = Vec::new();
        extract_env_reads_from_source(ts_code, Lang::TypeScript, "src/config.ts", &mut ts_reads);
        assert_eq!(ts_reads.len(), 4);
        assert!(ts_reads
            .iter()
            .any(|r| r.key == "JWT_SECRET" && !r.strictly_required));
        assert!(ts_reads
            .iter()
            .any(|r| r.key == "REDIS_HOST" && !r.strictly_required));
        assert!(ts_reads
            .iter()
            .any(|r| r.key == "NODE_ENV" && !r.strictly_required));
        assert!(ts_reads
            .iter()
            .any(|r| r.key == "API_KEY" && r.strictly_required));
    }

    #[test]
    fn test_extra_env_sources() {
        let mut reads = Vec::new();
        extract_env_reads_from_source(
            "const a = import.meta.env.VITE_API; const m = import.meta.env.MODE;",
            Lang::TypeScript,
            "a.ts",
            &mut reads,
        );
        assert!(reads.iter().any(|r| r.key == "VITE_API"));
        assert!(!reads.iter().any(|r| r.key == "MODE"));

        let mut py = Vec::new();
        extract_env_reads_from_source(
            "import os\nx = os.getenv('A', 'd')\ny = os.environ.get(\"B\")\n",
            Lang::Python,
            "a.py",
            &mut py,
        );
        assert!(py.iter().any(|r| r.key == "A"));
        assert!(py.iter().any(|r| r.key == "B"));

        let mut cs = Vec::new();
        extract_env_reads_from_source(
            "var x = configuration[\"Scout:BinaryPath\"]; var y = _config.GetValue<int>(\"Db:Port\");",
            Lang::CSharp,
            "a.cs",
            &mut cs,
        );
        assert!(cs.iter().any(|r| r.key == "Scout:BinaryPath"));
        assert!(cs.iter().any(|r| r.key == "Db:Port"));
    }

    #[test]
    fn test_compose_and_appsettings_keys() {
        let compose = "services:\n  web:\n    environment:\n      - API_URL=http://x\n      - DEBUG\n  db:\n    environment:\n      POSTGRES_PASSWORD: secret\n";
        let keys = compose_env_keys(compose);
        for k in ["API_URL", "DEBUG", "POSTGRES_PASSWORD"] {
            assert!(keys.contains(k), "{k}");
        }
        assert!(!keys.iter().any(|k| k.contains("secret")));

        let keys = appsettings_keys(r#"{"Db":{"Port":1}}"#);
        assert!(keys.contains("Db:Port") && keys.contains("Db__Port"));
    }
}
