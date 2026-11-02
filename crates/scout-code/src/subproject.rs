use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubProject {
    pub name: String,
    pub path: String, // Relative path from root, e.g. "engine" or "src/AgentForge.Api"
    pub manifest: String, // Relative path to manifest file, e.g. "engine/Cargo.toml"
    pub project_type: String, // "rust", "node", "dotnet", "go", "jvm", "python", "c/cpp"
}

/// Detect sub-project manifests in a workspace directory tree.
/// Skips common build/vcs directories (.git, node_modules, target, bin, obj, dist, etc.)
pub fn detect_subprojects(root: &Path) -> Vec<SubProject> {
    let mut projects = Vec::new();
    let mut visited_paths = std::collections::HashSet::new();

    scan_dir_for_projects(root, root, 0, 4, &mut projects, &mut visited_paths);

    // Sort projects by path for deterministic output
    projects.sort_by(|a, b| a.path.cmp(&b.path));
    projects
}

fn scan_dir_for_projects(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    projects: &mut Vec<SubProject>,
    visited: &mut std::collections::HashSet<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    if let Ok(canon) = dir.canonicalize() {
        if !visited.insert(canon) {
            return;
        }
    }

    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    let mut subdirs = Vec::new();
    let mut dir_files = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();

        if file_name.starts_with('.') && file_name != ".scout" && file_name != ".rekh" {
            continue;
        }

        if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
            // Ignore common non-project directory trees
            if matches!(
                file_name.as_str(),
                "node_modules"
                    | "target"
                    | "bin"
                    | "obj"
                    | ".git"
                    | "dist"
                    | "build"
                    | "vendor"
                    | ".next"
                    | ".venv"
                    | "venv"
                    | "__pycache__"
                    | ".scout"
                    | ".rekh"
                    | ".claude"
                    | ".gemini"
            ) {
                continue;
            }
            subdirs.push(path);
        } else {
            dir_files.push((file_name, path));
        }
    }

    // Determine relative directory from root
    let rel_dir = match dir.strip_prefix(root) {
        Ok(p) => {
            let s = p.to_string_lossy().replace('\\', "/");
            if s.is_empty() {
                ".".to_string()
            } else {
                s
            }
        }
        Err(_) => ".".to_string(),
    };

    let dir_name = if rel_dir == "." {
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "root".to_string())
    } else {
        dir.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| rel_dir.clone())
    };

    // Check for manifests in dir_files
    for (name, path) in &dir_files {
        let rel_manifest = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.clone());

        if name == "Cargo.toml" {
            let proj_name = extract_cargo_name(path).unwrap_or_else(|| dir_name.clone());
            projects.push(SubProject {
                name: proj_name,
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "rust".to_string(),
            });
            break;
        } else if name == "package.json" {
            let proj_name = extract_package_json_name(path).unwrap_or_else(|| dir_name.clone());
            projects.push(SubProject {
                name: proj_name,
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "node".to_string(),
            });
            break;
        } else if name.ends_with(".csproj") || name.ends_with(".fsproj") {
            let proj_name = name
                .strip_suffix(".csproj")
                .or_else(|| name.strip_suffix(".fsproj"))
                .unwrap_or(name)
                .to_string();
            projects.push(SubProject {
                name: proj_name,
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "dotnet".to_string(),
            });
            break;
        } else if name.ends_with(".sln") || name.ends_with(".slnx") {
            let proj_name = name
                .strip_suffix(".sln")
                .or_else(|| name.strip_suffix(".slnx"))
                .unwrap_or(name)
                .to_string();
            projects.push(SubProject {
                name: proj_name,
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "dotnet".to_string(),
            });
            break;
        } else if name == "go.mod" {
            let proj_name = extract_go_module_name(path).unwrap_or_else(|| dir_name.clone());
            projects.push(SubProject {
                name: proj_name,
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "go".to_string(),
            });
            break;
        } else if name == "pom.xml" || name == "build.gradle" || name == "build.gradle.kts" {
            projects.push(SubProject {
                name: dir_name.clone(),
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "jvm".to_string(),
            });
            break;
        } else if name == "pyproject.toml" || name == "requirements.txt" || name == "setup.py" {
            projects.push(SubProject {
                name: dir_name.clone(),
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "python".to_string(),
            });
            break;
        } else if name == "CMakeLists.txt" {
            projects.push(SubProject {
                name: dir_name.clone(),
                path: rel_dir.clone(),
                manifest: rel_manifest,
                project_type: "c/cpp".to_string(),
            });
            break;
        }
    }

    // Recurse into subdirectories
    for subdir in subdirs {
        scan_dir_for_projects(root, &subdir, depth + 1, max_depth, projects, visited);
    }
}

fn extract_cargo_name(manifest_path: &Path) -> Option<String> {
    let content = fs::read_to_string(manifest_path).ok()?;
    let mut in_package = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "[package]" {
            in_package = true;
            continue;
        }
        if in_package {
            if trimmed.starts_with('[') {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("name") {
                let rest = rest.trim();
                if let Some(rest) = rest.strip_prefix('=') {
                    let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
    }
    None
}

fn extract_package_json_name(manifest_path: &Path) -> Option<String> {
    let content = fs::read_to_string(manifest_path).ok()?;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
        if let Some(n) = v.get("name").and_then(|s| s.as_str()) {
            return Some(n.to_string());
        }
    }
    None
}

fn extract_go_module_name(manifest_path: &Path) -> Option<String> {
    let content = fs::read_to_string(manifest_path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("module ") {
            let mod_name = rest.trim();
            let seg = mod_name.split('/').next_back().unwrap_or(mod_name).trim();
            if !seg.is_empty() {
                return Some(seg.to_string());
            }
        }
    }
    None
}

/// Resolve a scope string to a normalized path prefix, checking detected subprojects.
pub fn resolve_scope(root: &Path, scope: &str) -> (String, Option<SubProject>) {
    let clean = scope.trim().trim_matches('/');
    if clean.is_empty() {
        return (String::new(), None);
    }

    let subprojects = detect_subprojects(root);
    // 1. Exact match on subproject name
    for sp in &subprojects {
        if sp.name.eq_ignore_ascii_case(clean) {
            return (sp.path.clone(), Some(sp.clone()));
        }
    }

    // 2. Exact match on subproject path
    for sp in &subprojects {
        let sp_clean = sp.path.trim_matches('/');
        if sp_clean.eq_ignore_ascii_case(clean) {
            return (sp.path.clone(), Some(sp.clone()));
        }
    }

    // 3. Fallback: treat scope as a path prefix
    (clean.to_string(), None)
}

/// Check if a relative file path belongs to the given scope or resolved path prefix.
pub fn matches_scope(file_path: &str, scope: &str, resolved_path: Option<&str>) -> bool {
    let clean_scope = scope.trim().trim_matches('/');
    if clean_scope.is_empty() {
        return true;
    }

    let norm_path = file_path.replace('\\', "/");
    let norm_scope = clean_scope.replace('\\', "/");

    // Check against resolved path if provided
    if let Some(rp) = resolved_path {
        let norm_rp = rp.trim_matches('/').replace('\\', "/");
        if !norm_rp.is_empty()
            && norm_rp != "."
            && (norm_path == norm_rp
                || norm_path.starts_with(&format!("{norm_rp}/"))
                || norm_path.contains(&format!("/{norm_rp}/")))
        {
            return true;
        }
    }

    // Check against clean_scope
    if norm_scope == "." {
        return true;
    }

    norm_path == norm_scope
        || norm_path.starts_with(&format!("{norm_scope}/"))
        || norm_path.contains(&format!("/{norm_scope}/"))
        || norm_path.ends_with(&format!("/{norm_scope}"))
        || norm_path.starts_with(&norm_scope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_detect_subprojects_in_monorepo() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        // 1. Rust crate
        let rust_dir = root.join("crates/my-rust-app");
        fs::create_dir_all(&rust_dir).unwrap();
        fs::write(
            rust_dir.join("Cargo.toml"),
            "[package]\nname = \"my-rust-app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        // 2. Node.js package
        let node_dir = root.join("frontend/web");
        fs::create_dir_all(&node_dir).unwrap();
        fs::write(
            node_dir.join("package.json"),
            r#"{"name": "@mono/web", "version": "1.0.0"}"#,
        )
        .unwrap();

        // 3. .NET project
        let dotnet_dir = root.join("src/AgentForge.Api");
        fs::create_dir_all(&dotnet_dir).unwrap();
        fs::write(
            dotnet_dir.join("AgentForge.Api.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk.Web\"></Project>",
        )
        .unwrap();

        // 4. Go service
        let go_dir = root.join("services/worker");
        fs::create_dir_all(&go_dir).unwrap();
        fs::write(
            go_dir.join("go.mod"),
            "module github.com/example/worker\n\ngo 1.22\n",
        )
        .unwrap();

        let subprojects = detect_subprojects(root);
        assert_eq!(subprojects.len(), 4);

        let names: Vec<&str> = subprojects.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"my-rust-app"));
        assert!(names.contains(&"@mono/web"));
        assert!(names.contains(&"AgentForge.Api"));
        assert!(names.contains(&"worker"));

        // Test scope resolution
        let (path_rust, sp_rust) = resolve_scope(root, "my-rust-app");
        assert_eq!(path_rust, "crates/my-rust-app");
        assert!(sp_rust.is_some());

        let (path_dotnet, sp_dotnet) = resolve_scope(root, "AgentForge.Api");
        assert_eq!(path_dotnet, "src/AgentForge.Api");
        assert!(sp_dotnet.is_some());

        // Test matches_scope
        assert!(matches_scope(
            "crates/my-rust-app/src/main.rs",
            "my-rust-app",
            Some(&path_rust)
        ));
        assert!(!matches_scope(
            "frontend/web/src/App.tsx",
            "my-rust-app",
            Some(&path_rust)
        ));
        assert!(matches_scope(
            "src/AgentForge.Api/Controllers/TestController.cs",
            "AgentForge.Api",
            Some(&path_dotnet)
        ));
        assert!(!matches_scope(
            "crates/my-rust-app/src/main.rs",
            "AgentForge.Api",
            Some(&path_dotnet)
        ));
    }
}
