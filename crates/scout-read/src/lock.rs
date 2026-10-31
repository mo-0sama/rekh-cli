//! Lockfiles: package counts and the top-level picture instead of thousands of pinned lines.

use scout_pack::tokens::count;
use serde_json::Value;
use std::collections::BTreeSet;

pub fn is_lockfile(name: &str) -> bool {
    matches!(
        name,
        "Cargo.lock"
            | "package-lock.json"
            | "npm-shrinkwrap.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "poetry.lock"
            | "go.sum"
            | "Gemfile.lock"
            | "composer.lock"
    )
}

/// `header`, then as many `items` as fit in `budget` tokens.
fn list_fit(header: String, items: &[String], budget: usize) -> String {
    let mut out = header;
    out.push('\n');
    let mut shown = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let mut trial = shown.clone();
        trial.push(it.as_str());
        let more = items.len() - i - 1;
        let candidate = format!(
            "{out}{}{}",
            trial.join(", "),
            if more > 0 {
                format!(", … +{more} more")
            } else {
                String::new()
            }
        );
        if count(&candidate) > budget && !shown.is_empty() {
            return format!(
                "{out}{}, … +{} more",
                shown.join(", "),
                items.len() - shown.len()
            );
        }
        shown.push(it.as_str());
    }
    format!("{out}{}", shown.join(", "))
}

fn quoted(line: &str, key: &str) -> Option<String> {
    let rest = line
        .trim()
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?;
    Some(rest.trim().trim_matches('"').to_string())
}

/// `[[package]]` blocks shared by Cargo.lock and poetry.lock.
fn toml_packages(content: &str) -> Vec<(String, String, bool, Vec<String>)> {
    let mut pkgs = Vec::new();
    for block in content.split("[[package]]").skip(1) {
        let (mut name, mut version, mut has_source) = (String::new(), String::new(), false);
        let mut deps = Vec::new();
        let mut in_deps = false;
        for line in block.lines() {
            let t = line.trim();
            if in_deps {
                if t.starts_with(']') {
                    in_deps = false;
                } else {
                    let d = t.trim_matches(|c| c == '"' || c == ',');
                    deps.push(d.split_whitespace().next().unwrap_or(d).to_string());
                }
                continue;
            }
            if let Some(v) = quoted(t, "name") {
                name = v;
            } else if let Some(v) = quoted(t, "version") {
                version = v;
            } else if t.starts_with("source") {
                has_source = true;
            } else if t.starts_with("dependencies") && t.ends_with('[') {
                in_deps = true;
            }
        }
        if !name.is_empty() {
            pkgs.push((name, version, has_source, deps));
        }
    }
    pkgs
}

pub fn summarize(name: &str, content: &str, budget: usize) -> Option<String> {
    match name {
        "Cargo.lock" | "poetry.lock" => {
            let pkgs = toml_packages(content);
            if pkgs.is_empty() {
                return None;
            }
            let local: Vec<_> = pkgs.iter().filter(|p| !p.2).collect();
            let ext: Vec<String> = pkgs
                .iter()
                .filter(|p| p.2)
                .map(|p| format!("{} {}", p.0, p.1))
                .collect();
            let mut head = format!(
                "{name}: {} packages ({} local, {} external)",
                pkgs.len(),
                local.len(),
                ext.len()
            );
            if name == "Cargo.lock" {
                for p in local.iter().take(12) {
                    let mut deps = p.3.clone();
                    deps.sort();
                    deps.dedup();
                    head.push_str(&format!("\nlocal {} {} -> {}", p.0, p.1, deps.join(", ")));
                }
            }
            let ext = if name == "poetry.lock" {
                pkgs.iter().map(|p| format!("{} {}", p.0, p.1)).collect()
            } else {
                ext
            };
            Some(list_fit(head, &ext, budget))
        }
        "package-lock.json" | "npm-shrinkwrap.json" => {
            let v: Value = serde_json::from_str(content).ok()?;
            let pkgs = v.get("packages")?.as_object()?;
            let mut items: Vec<String> = pkgs
                .iter()
                .filter(|(k, _)| !k.is_empty())
                .map(|(k, p)| {
                    let n = k.rsplit("node_modules/").next().unwrap_or(k);
                    format!(
                        "{n}@{}",
                        p.get("version").and_then(Value::as_str).unwrap_or("?")
                    )
                })
                .collect();
            items.sort();
            let mut head = format!("{name}: {} packages", items.len());
            if let Some(root) = pkgs.get("") {
                for key in ["dependencies", "devDependencies"] {
                    if let Some(d) = root.get(key).and_then(Value::as_object) {
                        let names: Vec<&str> = d.keys().map(String::as_str).collect();
                        head.push_str(&format!("\n{key} ({}): {}", names.len(), names.join(", ")));
                    }
                }
            }
            Some(list_fit(head, &items, budget))
        }
        "composer.lock" => {
            let v: Value = serde_json::from_str(content).ok()?;
            let mut items = Vec::new();
            for key in ["packages", "packages-dev"] {
                for p in v.get(key)?.as_array()? {
                    items.push(format!(
                        "{}@{}",
                        p.get("name").and_then(Value::as_str).unwrap_or("?"),
                        p.get("version").and_then(Value::as_str).unwrap_or("?")
                    ));
                }
            }
            items.sort();
            Some(list_fit(
                format!("{name}: {} packages", items.len()),
                &items,
                budget,
            ))
        }
        "yarn.lock" => {
            let mut names = BTreeSet::new();
            let mut current = String::new();
            let mut items = Vec::new();
            for line in content.lines() {
                if !line.starts_with(' ') && line.ends_with(':') && !line.starts_with('#') {
                    let first = line
                        .trim_end_matches(':')
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_matches('"');
                    current = first.rsplit_once('@').map_or(first, |(n, _)| n).to_string();
                } else if let Some(v) = line.trim().strip_prefix("version ") {
                    if names.insert(format!("{current}@{}", v.trim_matches('"'))) {
                        items.push(format!("{current}@{}", v.trim_matches('"')));
                    }
                }
            }
            items.sort();
            Some(list_fit(
                format!("{name}: {} packages", items.len()),
                &items,
                budget,
            ))
        }
        "pnpm-lock.yaml" => {
            let mut items = Vec::new();
            let mut in_packages = false;
            for line in content.lines() {
                if !line.starts_with(' ') {
                    in_packages = line.trim_end() == "packages:";
                    continue;
                }
                if in_packages
                    && line.starts_with("  ")
                    && !line.starts_with("   ")
                    && line.trim_end().ends_with(':')
                {
                    items.push(
                        line.trim()
                            .trim_end_matches(':')
                            .trim_matches(['\'', '/'])
                            .to_string(),
                    );
                }
            }
            items.sort();
            Some(list_fit(
                format!("{name}: {} packages", items.len()),
                &items,
                budget,
            ))
        }
        "go.sum" => {
            let mut set = BTreeSet::new();
            for line in content.lines() {
                let mut p = line.split_whitespace();
                if let (Some(m), Some(v)) = (p.next(), p.next()) {
                    set.insert(format!("{m}@{}", v.trim_end_matches("/go.mod")));
                }
            }
            let items: Vec<String> = set.into_iter().collect();
            Some(list_fit(
                format!("{name}: {} module versions", items.len()),
                &items,
                budget,
            ))
        }
        "Gemfile.lock" => {
            let mut items = Vec::new();
            for line in content.lines() {
                if line.starts_with("    ") && !line.starts_with("     ") {
                    items.push(
                        line.trim()
                            .replace(" (", "@")
                            .trim_end_matches(')')
                            .to_string(),
                    );
                }
            }
            Some(list_fit(
                format!("{name}: {} gems", items.len()),
                &items,
                budget,
            ))
        }
        _ => None,
    }
}

/// `name -> versions` for any supported lockfile, for diffing two revisions of it.
pub fn packages(
    name: &str,
    content: &str,
) -> Option<std::collections::BTreeMap<String, BTreeSet<String>>> {
    let mut map: std::collections::BTreeMap<String, BTreeSet<String>> = Default::default();
    let mut add = |n: &str, v: &str| {
        map.entry(n.to_string()).or_default().insert(v.to_string());
    };
    match name {
        "Cargo.lock" | "poetry.lock" => {
            let pkgs = toml_packages(content);
            if pkgs.is_empty() {
                return None;
            }
            pkgs.iter().for_each(|p| add(&p.0, &p.1));
        }
        "package-lock.json" | "npm-shrinkwrap.json" => {
            let v: Value = serde_json::from_str(content).ok()?;
            for (k, p) in v.get("packages")?.as_object()? {
                if k.is_empty() {
                    continue;
                }
                let n = k.rsplit("node_modules/").next().unwrap_or(k);
                add(n, p.get("version").and_then(Value::as_str).unwrap_or("?"));
            }
        }
        "composer.lock" => {
            let v: Value = serde_json::from_str(content).ok()?;
            for key in ["packages", "packages-dev"] {
                for p in v.get(key)?.as_array()? {
                    add(
                        p.get("name").and_then(Value::as_str).unwrap_or("?"),
                        p.get("version").and_then(Value::as_str).unwrap_or("?"),
                    );
                }
            }
        }
        "yarn.lock" => {
            let mut current = String::new();
            for line in content.lines() {
                if !line.starts_with(' ') && line.ends_with(':') && !line.starts_with('#') {
                    let first = line
                        .trim_end_matches(':')
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_matches('"');
                    current = first.rsplit_once('@').map_or(first, |(n, _)| n).to_string();
                } else if let Some(v) = line.trim().strip_prefix("version ") {
                    add(&current, v.trim_matches('"'));
                }
            }
        }
        "go.sum" => {
            for line in content.lines() {
                let mut p = line.split_whitespace();
                if let (Some(m), Some(v)) = (p.next(), p.next()) {
                    add(m, v.trim_end_matches("/go.mod"));
                }
            }
        }
        "Gemfile.lock" => {
            for line in content.lines() {
                if line.starts_with("    ") && !line.starts_with("     ") {
                    if let Some((n, v)) = line.trim().split_once(" (") {
                        add(n, v.trim_end_matches(')'));
                    }
                }
            }
        }
        _ => return None,
    }
    Some(map)
}
