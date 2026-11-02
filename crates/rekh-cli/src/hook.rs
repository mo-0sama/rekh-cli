use anyhow::{Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Marker used to find (and replace/remove) the entry this module installs.
const HOOK_MARKER: &str = "rekh hook rewrite";
/// Pre-rename marker; still recognised so old installs can be detected and removed.
const LEGACY_HOOK_MARKER: &str = "rekh hook rewrite";
/// Backup content meaning "settings.json did not exist before `rekh hook install`".
const ABSENT_MARKER: &str = "__SCOUT_ABSENT__";

#[derive(Subcommand, Debug, Clone)]
pub enum HookAction {
    /// Install Claude Code PreToolUse hook for Bash.
    Install {
        /// Target Claude Code agent (default: true).
        #[arg(long, default_value_t = true)]
        claude_code: bool,
        /// Only print the hook configuration snippet without writing to file.
        #[arg(long)]
        print: bool,
        /// Custom path to settings.json (default: .claude/settings.json in workspace).
        #[arg(long)]
        settings: Option<PathBuf>,
        /// Token budget to insert into rewritten commands (default: 800).
        #[arg(long, default_value_t = 800)]
        budget: usize,
        /// Auto-approve rewritten commands (skips Claude Code's permission prompt for them).
        /// Without this flag rewritten commands still ask for confirmation.
        #[arg(long)]
        auto_allow: bool,
    },
    /// Uninstall Claude Code PreToolUse hook.
    Uninstall {
        /// Target Claude Code agent (default: true).
        #[arg(long, default_value_t = true)]
        claude_code: bool,
        /// Custom path to settings.json (default: .claude/settings.json in workspace).
        #[arg(long)]
        settings: Option<PathBuf>,
    },
    /// Rewrite input tool command on stdin, outputting PreToolUse response JSON on stdout.
    /// Prints nothing (no opinion) when the command is not rewritten.
    Rewrite {
        /// Token budget to insert into rewritten command.
        #[arg(long, default_value_t = 800)]
        budget: usize,
        /// Auto-approve rewritten commands instead of asking.
        #[arg(long)]
        auto_allow: bool,
    },
}

/// `NAME=value` shell assignment token (the prefix of `RUST_LOG=1 cargo test`).
fn is_env_assignment(token: &str) -> bool {
    match token.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// Check if a shell command should be rewritten to `rekh run --budget <N> -- <cmd>`.
///
/// Only simple, single commands are rewritten. Anything that chains, pipes, redirects or
/// substitutes is passed through untouched, because wrapping it would change what it does.
pub fn rewrite_command(command: &str, budget: usize) -> Option<String> {
    let cmd = command.trim();
    if cmd.is_empty() {
        return None;
    }

    if cmd.contains(['|', '&', ';', '>', '<', '`', '\n']) || cmd.contains("$(") {
        return None;
    }

    // Keep leading `VAR=value` assignments in front of `rekh run` so the child inherits them.
    let mut rest = cmd;
    let mut prefix = String::new();
    while let Some(token) = rest.split_whitespace().next() {
        if !is_env_assignment(token) {
            break;
        }
        prefix.push_str(token);
        prefix.push(' ');
        rest = rest[token.len()..].trim_start();
    }

    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let first = *tokens.first()?;

    if first == "scout" || first == "rekh" {
        return None;
    }

    let interactive = [
        "vim", "vi", "nano", "emacs", "less", "more", "top", "htop", "ssh", "bash", "zsh", "sh",
        "python", "python3", "node", "irb", "psql", "mysql", "cat",
    ];
    if interactive.contains(&first) {
        return None;
    }

    let second = tokens.get(1).copied();
    let should_rewrite = match first {
        "cargo" => matches!(second, Some("build" | "test" | "check" | "clippy")),
        "dotnet" => matches!(second, Some("build" | "test")),
        "npm" | "pnpm" | "yarn" => {
            second == Some("test")
                || (second == Some("run") && tokens.get(2) == Some(&"build"))
                || (first == "yarn" && second == Some("build"))
        }
        "pytest" | "tsc" | "eslint" => true,
        "go" => matches!(second, Some("build" | "test")),
        "gradle" | "./gradlew" => matches!(second, Some("build" | "test" | "check")),
        "mvn" | "./mvnw" => {
            matches!(
                second,
                Some("test" | "compile" | "package" | "install" | "clean")
            )
        }
        "git" => second == Some("status"),
        _ => false,
    };

    if should_rewrite {
        Some(format!("{prefix}rekh run --budget {budget} -- {rest}"))
    } else {
        None
    }
}

/// `cat <one large data/log/lock file>` becomes `rekh read`. Everything else is left alone:
/// small files, several arguments, flags, globs, and anything outside the working directory
/// (where `rekh read` would refuse and `cat` would not).
fn rewrite_cat(command: &str, cwd: Option<&std::path::Path>, budget: usize) -> Option<String> {
    const MIN_BYTES: u64 = 16 * 1024;
    let cmd = command.trim();
    if cmd.contains([
        '|', '&', ';', '>', '<', '`', '\n', '*', '?', '$', '"', '\'', '\\',
    ]) {
        return None;
    }
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    let [first, path] = tokens.as_slice() else {
        return None;
    };
    if *first != "cat" || path.starts_with('-') {
        return None;
    }
    let p = std::path::Path::new(path);
    let name = p.file_name()?.to_str()?;
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let wanted = matches!(
        ext.as_deref(),
        Some("json" | "jsonl" | "ndjson" | "csv" | "tsv" | "log")
    ) || scout_read::lock::is_lockfile(name);
    if !wanted {
        return None;
    }
    let cwd = cwd?.canonicalize().ok()?;
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
    .canonicalize()
    .ok()?;
    if !resolved.starts_with(&cwd) || std::fs::metadata(&resolved).ok()?.len() < MIN_BYTES {
        return None;
    }
    Some(format!("rekh read --budget {budget} {path}"))
}

/// Handle a Claude Code PreToolUse JSON payload on stdin.
///
/// Returns `None` when the hook has no opinion (not a Bash call, unparseable input, or a command
/// we don't rewrite). The caller must then print nothing and exit 0, so Claude Code's normal
/// permission flow decides. A rewrite asks for confirmation unless `auto_allow` is set.
pub fn handle_rewrite(input: &str, budget: usize, auto_allow: bool) -> Result<Option<String>> {
    let Ok(val) = serde_json::from_str::<Value>(input) else {
        return Ok(None);
    };

    let tool = val
        .get("tool_name")
        .or_else(|| val.get("tool"))
        .and_then(|v| v.as_str());
    if tool != Some("Bash") {
        return Ok(None);
    }

    let Some(tool_input) = val.get("tool_input").or_else(|| val.get("input")) else {
        return Ok(None);
    };
    let Some(command) = tool_input.get("command").and_then(|c| c.as_str()) else {
        return Ok(None);
    };
    let cwd = val
        .get("cwd")
        .and_then(|c| c.as_str())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let Some(rewritten) =
        rewrite_command(command, budget).or_else(|| rewrite_cat(command, cwd.as_deref(), budget))
    else {
        return Ok(None);
    };

    // `updatedInput` replaces the whole input object, so carry the other fields over.
    let mut updated = tool_input.clone();
    updated["command"] = Value::String(rewritten);

    let decision = if auto_allow { "allow" } else { "ask" };
    Ok(Some(serde_json::to_string_pretty(&json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": "Scout wraps this command to return compact, token-budgeted output.",
            "updatedInput": updated,
            "additionalContext": "Rewritten by Scout to provide compact token-budgeted output."
        }
    }))?))
}

pub fn get_default_settings_path(root: &Path) -> PathBuf {
    root.join(".claude").join("settings.json")
}

fn hook_command(budget: usize, auto_allow: bool) -> String {
    let mut cmd = format!("{HOOK_MARKER} --budget {budget}");
    if auto_allow {
        cmd.push_str(" --auto-allow");
    }
    cmd
}

fn is_scout_entry(hook: &Value) -> bool {
    hook.get("command")
        .and_then(|c| c.as_str())
        .is_some_and(|c| c.contains(HOOK_MARKER) || c.contains(LEGACY_HOOK_MARKER))
}

/// Remove scout's entry from `PreToolUse`. Containers that this emptied are pruned; anything the
/// user put there is left alone. Returns whether an entry was removed.
fn remove_scout_entries(doc: &mut Value) -> bool {
    let mut removed = false;
    let Some(hooks) = doc.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
        return false;
    };

    if let Some(pre) = hooks.get_mut("PreToolUse").and_then(|p| p.as_array_mut()) {
        pre.retain_mut(|item| {
            let Some(inner) = item.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
                return true;
            };
            let before = inner.len();
            inner.retain(|h| !is_scout_entry(h));
            let touched = inner.len() != before;
            removed |= touched;
            !(touched && inner.is_empty())
        });
        if removed && pre.is_empty() {
            hooks.remove("PreToolUse");
        }
    }

    if removed && hooks.is_empty() {
        if let Some(obj) = doc.as_object_mut() {
            obj.remove("hooks");
        }
    }
    removed
}

/// Add (or replace) scout's entry under the `Bash` matcher of `PreToolUse`.
fn add_scout_entry(doc: &mut Value, budget: usize, auto_allow: bool) {
    remove_scout_entries(doc);
    if !doc.is_object() {
        *doc = json!({});
    }
    let hooks = doc
        .as_object_mut()
        .expect("object")
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let pre = hooks
        .as_object_mut()
        .expect("object")
        .entry("PreToolUse")
        .or_insert_with(|| json!([]));
    if !pre.is_array() {
        *pre = json!([]);
    }
    let pre = pre.as_array_mut().expect("array");

    let entry = json!({ "type": "command", "command": hook_command(budget, auto_allow) });
    let bash = pre
        .iter_mut()
        .find(|item| item.get("matcher").and_then(|m| m.as_str()) == Some("Bash"));
    match bash {
        Some(item) => {
            let inner = item
                .as_object_mut()
                .expect("matcher entries are objects")
                .entry("hooks")
                .or_insert_with(|| json!([]));
            if !inner.is_array() {
                *inner = json!([]);
            }
            inner.as_array_mut().expect("array").push(entry);
        }
        None => pre.push(json!({ "matcher": "Bash", "hooks": [entry] })),
    }
}

pub fn install_hook(
    settings_path: &Path,
    print_only: bool,
    budget: usize,
    auto_allow: bool,
) -> Result<()> {
    if print_only {
        let mut snippet = json!({});
        add_scout_entry(&mut snippet, budget, auto_allow);
        println!("{}", serde_json::to_string_pretty(&snippet)?);
        return Ok(());
    }

    if let Some(parent) = settings_path.parent().filter(|p| !p.exists()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }

    let backup_path = settings_path.with_extension("json.rekh-bak");
    let mut doc: Value = if settings_path.exists() {
        let content = fs::read_to_string(settings_path)?;
        let parsed = if content.trim().is_empty() {
            json!({})
        } else {
            // Never overwrite a settings file we can't parse (e.g. one with comments).
            serde_json::from_str(&content).with_context(|| {
                format!(
                    "{} is not valid JSON; fix it or use `--print` and add the hook by hand",
                    settings_path.display()
                )
            })?
        };
        if !backup_path.exists() {
            fs::write(&backup_path, &content)?;
        }
        parsed
    } else {
        if !backup_path.exists() {
            fs::write(&backup_path, ABSENT_MARKER)?;
        }
        json!({})
    };

    add_scout_entry(&mut doc, budget, auto_allow);

    fs::write(settings_path, serde_json::to_string_pretty(&doc)?)?;
    println!("Installed rekh hook in {}", settings_path.display());
    if auto_allow {
        println!("Warning: --auto-allow skips the permission prompt for rewritten commands.");
    }
    Ok(())
}

/// Remove only scout's own entry. Settings the user changed after install are preserved.
/// If nothing else differs from the pre-install state, the original bytes are restored.
pub fn uninstall_hook(settings_path: &Path) -> Result<()> {
    let backup_path = settings_path.with_extension("json.rekh-bak");
    let backup = fs::read_to_string(&backup_path).ok();

    if !settings_path.exists() {
        let _ = fs::remove_file(&backup_path);
        return Ok(());
    }

    let content = fs::read_to_string(settings_path)?;
    let mut doc: Value = serde_json::from_str(&content).with_context(|| {
        format!(
            "{} is not valid JSON; remove the `{HOOK_MARKER}` entry by hand",
            settings_path.display()
        )
    })?;
    let removed = remove_scout_entries(&mut doc);

    match backup.as_deref() {
        Some(ABSENT_MARKER) if doc == json!({}) => {
            // scout created the file and nothing else lives in it.
            fs::remove_file(settings_path)?;
            let _ = fs::remove_file(&backup_path);
            println!(
                "Uninstalled rekh hook (removed {})",
                settings_path.display()
            );
        }
        Some(original)
            if original != ABSENT_MARKER
                && serde_json::from_str::<Value>(original).ok().as_ref() == Some(&doc) =>
        {
            // Same JSON as before install: put the original bytes back.
            fs::write(settings_path, original)?;
            let _ = fs::remove_file(&backup_path);
            println!(
                "Uninstalled rekh hook (restored {})",
                settings_path.display()
            );
        }
        _ => {
            if removed {
                fs::write(settings_path, serde_json::to_string_pretty(&doc)?)?;
            }
            // The snapshot no longer describes the file; don't leave it around to be misused.
            let _ = fs::remove_file(&backup_path);
            println!(
                "Uninstalled rekh hook from {} (other settings kept)",
                settings_path.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rw(cmd: &str) -> Option<String> {
        rewrite_command(cmd, 800)
    }

    fn wrapped(cmd: &str) -> Option<String> {
        Some(format!("rekh run --budget 800 -- {cmd}"))
    }

    #[test]
    fn test_rewrite_allow_list() {
        for cmd in [
            "cargo build",
            "cargo test --all",
            "cargo check",
            "cargo clippy --all-targets",
            "dotnet build",
            "dotnet test",
            "npm test",
            "npm run build",
            "pnpm test",
            "pnpm run build",
            "yarn test",
            "yarn run build",
            "pytest tests/",
            "go build ./...",
            "go test ./...",
            "tsc",
            "eslint .",
            "gradle build",
            "mvn test",
            "git status",
        ] {
            assert_eq!(rw(cmd), wrapped(cmd), "{cmd}");
        }
    }

    #[test]
    fn test_rewrite_pass_through() {
        for cmd in [
            "vim file.rs",
            "nano README.md",
            "python script.py",
            "cargo test | grep FAILED",
            "git status | head",
            "rekh run cargo test",
            "rekh brief something",
            "git diff",
            "cat Cargo.toml",
            "cargo run",
            "rm -rf ./build",
            "",
        ] {
            assert_eq!(rw(cmd), None, "{cmd}");
        }
    }

    #[test]
    fn test_rewrite_passes_through_chaining_redirects_and_substitution() {
        for cmd in [
            "cargo test > out.txt",
            "cargo test >> out.txt",
            "cargo test 2> err.txt",
            "cargo test 2>&1",
            "cargo build && cargo test",
            "cargo build; cargo test",
            "cargo test || true",
            "cargo test &",
            "cargo test $(echo x)",
            "cargo test `echo x`",
            "cargo test\nrm -rf x",
            "pytest < input.txt",
        ] {
            assert_eq!(rw(cmd), None, "{cmd}");
        }
    }

    #[test]
    fn test_rewrite_keeps_env_prefix() {
        assert_eq!(
            rw("RUST_LOG=1 cargo test"),
            Some("RUST_LOG=1 rekh run --budget 800 -- cargo test".into())
        );
        assert_eq!(
            rw("A=1 B=two  pytest -q"),
            Some("A=1 B=two rekh run --budget 800 -- pytest -q".into())
        );
        // an assignment in front of a non-allow-listed command is still passed through
        assert_eq!(rw("RUST_LOG=1 cargo run"), None);
        assert_eq!(rw("RUST_LOG=1"), None);
    }

    fn payload(tool: &str, command: &str) -> String {
        json!({ "tool_name": tool, "tool_input": { "command": command, "timeout": 5000 } })
            .to_string()
    }

    #[test]
    fn test_rewrite_asks_by_default_and_keeps_other_input_fields() {
        let out = handle_rewrite(&payload("Bash", "cargo test"), 800, false)
            .unwrap()
            .expect("rewrite");
        let val: Value = serde_json::from_str(&out).unwrap();
        let o = &val["hookSpecificOutput"];
        assert_eq!(o["hookEventName"], "PreToolUse");
        assert_eq!(o["permissionDecision"], "ask");
        assert_eq!(
            o["updatedInput"]["command"],
            "rekh run --budget 800 -- cargo test"
        );
        assert_eq!(o["updatedInput"]["timeout"], 5000);
    }

    #[test]
    fn test_rewrite_allows_only_with_auto_allow() {
        let out = handle_rewrite(&payload("Bash", "cargo test"), 800, true)
            .unwrap()
            .expect("rewrite");
        let val: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(val["hookSpecificOutput"]["permissionDecision"], "allow");
    }

    #[test]
    fn test_no_opinion_cases_print_nothing() {
        // dangerous or unrelated commands, other tools, bad JSON, missing fields
        assert!(
            handle_rewrite(&payload("Bash", "rm -rf ./build"), 800, true)
                .unwrap()
                .is_none()
        );
        assert!(handle_rewrite(&payload("Write", "cargo test"), 800, true)
            .unwrap()
            .is_none());
        assert!(handle_rewrite("not json", 800, true).unwrap().is_none());
        assert!(handle_rewrite("{}", 800, true).unwrap().is_none());
        assert!(handle_rewrite(r#"{"tool_name":"Bash"}"#, 800, true)
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_remove_scout_entries_keeps_user_hooks() {
        let mut doc = json!({
            "hooks": { "PreToolUse": [
                { "matcher": "Bash", "hooks": [
                    { "type": "command", "command": "my-guard" },
                    { "type": "command", "command": "rekh hook rewrite --budget 800" }
                ]},
                { "matcher": "Edit", "hooks": [{ "type": "command", "command": "fmt" }] }
            ]}
        });
        assert!(remove_scout_entries(&mut doc));
        assert_eq!(
            doc["hooks"]["PreToolUse"][0]["hooks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            doc["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "my-guard"
        );
        assert_eq!(doc["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn test_add_scout_entry_replaces_instead_of_duplicating() {
        let mut doc = json!({});
        add_scout_entry(&mut doc, 800, false);
        add_scout_entry(&mut doc, 1200, true);
        let hooks = doc["hooks"]["PreToolUse"][0]["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 1);
        assert_eq!(
            hooks[0]["command"],
            "rekh hook rewrite --budget 1200 --auto-allow"
        );
    }
}
