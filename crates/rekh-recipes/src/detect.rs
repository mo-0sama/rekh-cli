use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub project_type: String,
    pub build_command: Option<String>,
    pub test_command: Option<String>,
    pub markers_found: Vec<String>,
}

/// The project's detected test command, or `cargo test` when nothing is recognised.
pub fn default_test_command(root: &Path) -> String {
    detect_project(root)
        .test_command
        .unwrap_or_else(|| "cargo test".to_string())
}

pub fn detect_project(root: &Path) -> ProjectInfo {
    let mut markers = Vec::new();
    let mut project_type = "unknown".to_string();
    let mut build_cmd = None;
    let mut test_cmd = None;

    // 1. Cargo.toml
    if root.join("Cargo.toml").exists() {
        markers.push("Cargo.toml".to_string());
        project_type = "rust".to_string();
        build_cmd = Some("cargo build".to_string());
        test_cmd = Some("cargo test".to_string());
        return ProjectInfo {
            project_type,
            build_command: build_cmd,
            test_command: test_cmd,
            markers_found: markers,
        };
    }

    // 2. .NET: *.sln, *.slnx, *.csproj
    let mut has_dotnet = false;
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".sln") || name.ends_with(".slnx") || name.ends_with(".csproj") {
                markers.push(name);
                has_dotnet = true;
            }
        }
    }
    if has_dotnet {
        project_type = "dotnet".to_string();
        build_cmd = Some("dotnet build".to_string());
        test_cmd = Some("dotnet test".to_string());
        return ProjectInfo {
            project_type,
            build_command: build_cmd,
            test_command: test_cmd,
            markers_found: markers,
        };
    }

    // 3. Node.js: package.json
    let pkg_json = root.join("package.json");
    if pkg_json.exists() {
        markers.push("package.json".to_string());
        project_type = "node".to_string();

        let pm = if root.join("pnpm-lock.yaml").exists() {
            markers.push("pnpm-lock.yaml".to_string());
            "pnpm"
        } else if root.join("yarn.lock").exists() {
            markers.push("yarn.lock".to_string());
            "yarn"
        } else if root.join("bun.lockb").exists() || root.join("bun.lock").exists() {
            markers.push("bun.lock".to_string());
            "bun"
        } else {
            "npm"
        };

        let has_build_script = fs::read_to_string(&pkg_json)
            .map(|s| s.contains("\"build\""))
            .unwrap_or(false);
        let has_test_script = fs::read_to_string(&pkg_json)
            .map(|s| s.contains("\"test\""))
            .unwrap_or(false);

        if has_build_script {
            build_cmd = Some(format!("{} run build", pm));
        }
        if has_test_script {
            test_cmd = Some(format!("{} test", pm));
        }

        return ProjectInfo {
            project_type,
            build_command: build_cmd,
            test_command: test_cmd,
            markers_found: markers,
        };
    }

    // 4. Python: pyproject.toml or requirements.txt
    if root.join("pyproject.toml").exists() || root.join("requirements.txt").exists() {
        if root.join("pyproject.toml").exists() {
            markers.push("pyproject.toml".to_string());
        }
        if root.join("requirements.txt").exists() {
            markers.push("requirements.txt".to_string());
        }
        project_type = "python".to_string();
        test_cmd = Some("pytest".to_string());
        return ProjectInfo {
            project_type,
            build_command: None,
            test_command: test_cmd,
            markers_found: markers,
        };
    }

    // 5. Go: go.mod
    if root.join("go.mod").exists() {
        markers.push("go.mod".to_string());
        project_type = "go".to_string();
        build_cmd = Some("go build ./...".to_string());
        test_cmd = Some("go test ./...".to_string());
        return ProjectInfo {
            project_type,
            build_command: build_cmd,
            test_command: test_cmd,
            markers_found: markers,
        };
    }

    ProjectInfo {
        project_type,
        build_command: build_cmd,
        test_command: test_cmd,
        markers_found: markers,
    }
}
