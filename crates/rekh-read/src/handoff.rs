//! `rekh handoff`: compress session state, errors, changes, and transcripts
//! into a concise handoff brief for the next attempt or session.

use crate::changes::{changes, ChangesOptions};
use anyhow::Result;
use regex::Regex;
use rekh_pack::budget::fit_lines;
use rekh_pack::drain::Drain;
use rekh_pack::redactor::redact_secrets;
use rekh_pack::tokens::count;
use rekh_store::{SessionHandoffRecord, Store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024; // 8 MB
const HEAD_BYTES: usize = 1024 * 1024; // 1 MB
const TAIL_BYTES: usize = 7 * 1024 * 1024; // 7 MB

fn failure_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)(",
            r"^\s*(error|fatal|panic)(\[[A-Z0-9]+\])?:|",
            r"^(E|FAILED|FAIL)\b|",
            r"Traceback \(most recent call last\)|",
            r"\b[1-9]\d*\s+(failed|failing|errors?)\b|",
            r"Unhandled exception|",
            r"thread\s+'.*'\s+panicked|",
            r"error\s+TS\d+|",
            r"error\s+CS\d+|",
            r"Build FAILED|",
            r"npm ERR!|",
            r"exit(?:ed with)?\s+code\s+[1-9]\d*",
            r")"
        ))
        .unwrap()
    })
}

fn not_failure_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b0\s+(failed|failing|errors?)\b|test result:\s*ok\b").unwrap()
    })
}

fn tool_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[tool\]\s+([^\s(]+)\s*\(([^)]+)\)\s*:\s*(.*)$").unwrap())
}

fn is_failure_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if not_failure_regex().is_match(trimmed) {
        return false;
    }
    failure_regex().is_match(trimmed)
}

fn is_command_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "bash"
        || lower == "exec"
        || lower == "command"
        || lower == "sh"
        || lower == "terminal"
        || lower.contains("bash")
        || lower.contains("exec")
        || lower.contains("command")
}

fn is_edit_or_write_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("edit") || lower.contains("write")
}

fn is_read_or_search_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("read")
        || lower.contains("search")
        || lower.contains("grep")
        || lower.contains("find")
}

pub struct HandoffOptions<'a> {
    pub session: &'a str,
    pub goal: Option<&'a str>,
    pub transcript: Option<&'a str>,
    pub transcript_path: Option<&'a str>,
    pub since: Option<&'a str>, // git rev for the change summary; default working tree vs HEAD
    pub budget: usize,          // default 800
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffSection {
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub markdown: String,
    pub tokens: usize,
    pub raw_tokens: usize,
    pub transcript_handle: Option<String>,
    pub sections: Vec<HandoffSection>,
}

#[derive(Default, Debug)]
struct ParsedTranscript {
    edited_files: Vec<String>,
    tried_and_failed: Vec<FailedCommand>,
    orchestrator_failures: Vec<String>,
    last_distinct_errors: Vec<String>,
    last_assistant_msg: Option<String>,
}

#[derive(Debug, Clone)]
struct FailedCommand {
    command: String,
    error_line: String,
}

#[derive(Debug, Clone)]
struct ToolUseInfo {
    name: String,
    command: Option<String>,
    file_path: Option<String>,
}

/// Cap transcript input at 8 MB; beyond that keep head 1 MB and tail 7 MB.
fn cap_transcript(text: &str) -> (String, bool) {
    if text.len() <= MAX_TRANSCRIPT_BYTES {
        return (text.to_string(), false);
    }

    let mut head_end = HEAD_BYTES.min(text.len());
    while !text.is_char_boundary(head_end) && head_end > 0 {
        head_end -= 1;
    }
    let head = &text[..head_end];

    let mut tail_start = text.len().saturating_sub(TAIL_BYTES);
    while !text.is_char_boundary(tail_start) && tail_start < text.len() {
        tail_start += 1;
    }
    let tail = &text[tail_start..];
    let note = "\n\n[... transcript truncated: kept 1 MB head and 7 MB tail ...]\n\n";
    let mut capped = String::with_capacity(head.len() + note.len() + tail.len());
    capped.push_str(head);
    capped.push_str(note);
    capped.push_str(tail);
    (capped, true)
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max_chars).collect();
        format!("{truncated}...")
    }
}

fn extract_text_content(val: &serde_json::Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                parts.push(s.to_string());
            } else if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                parts.push(text.to_string());
            }
        }
        return parts.join("\n");
    }
    String::new()
}

fn extract_primary_error_line(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_failure_line(trimmed) {
            return truncate_str(trimmed, 300);
        }
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return truncate_str(trimmed, 300);
        }
    }
    String::new()
}

fn extract_from_json(
    val: &serde_json::Value,
    tool_uses: &mut HashMap<String, ToolUseInfo>,
    last_cmd: &mut Option<String>,
    commands: &mut Vec<FailedCommand>,
    files: &mut HashSet<String>,
    last_errors: &mut Vec<String>,
    last_assistant: &mut Option<String>,
) {
    if let Some(arr) = val.as_array() {
        for item in arr {
            extract_from_json(
                item,
                tool_uses,
                last_cmd,
                commands,
                files,
                last_errors,
                last_assistant,
            );
        }
        return;
    }

    let obj = match val.as_object() {
        Some(o) => o,
        None => return,
    };

    let item_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");

    // Ignore system and init lines
    if item_type == "system" || item_type == "init" {
        return;
    }

    // Final result line: {"type":"result","result":"...","is_error":...}
    if item_type == "result" {
        if let Some(res) = obj.get("result").and_then(|v| v.as_str()) {
            if !res.trim().is_empty() {
                *last_assistant = Some(res.trim().to_string());
            }
        }
        let is_error = obj
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_error {
            let res_text = obj.get("result").and_then(|v| v.as_str()).unwrap_or("");
            let err_line = extract_primary_error_line(res_text);
            if !err_line.is_empty() {
                commands.push(FailedCommand {
                    command: "result".to_string(),
                    error_line: err_line.clone(),
                });
                last_errors.push(err_line);
            }
        }
        return;
    }

    // tool_use block
    if item_type == "tool_use" {
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut cmd_str = None;
        let mut file_str = None;

        if let Some(input) = obj.get("input") {
            if is_command_tool(&name) {
                if let Some(cmd) = input
                    .get("command")
                    .or_else(|| input.get("cmd"))
                    .and_then(|v| v.as_str())
                {
                    let trimmed = cmd.trim().to_string();
                    *last_cmd = Some(trimmed.clone());
                    cmd_str = Some(trimmed);
                }
            } else if is_edit_or_write_tool(&name) {
                if let Some(path) = input
                    .get("file_path")
                    .or_else(|| input.get("path"))
                    .or_else(|| input.get("filename"))
                    .or_else(|| input.get("file"))
                    .and_then(|v| v.as_str())
                {
                    let trimmed = path.trim().to_string();
                    files.insert(trimmed.clone());
                    file_str = Some(trimmed);
                }
            }
        }

        if !id.is_empty() {
            tool_uses.insert(
                id,
                ToolUseInfo {
                    name,
                    command: cmd_str,
                    file_path: file_str,
                },
            );
        }
        return;
    }

    // tool_result block
    if item_type == "tool_result" {
        let tool_use_id = obj
            .get("tool_use_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let is_error = obj
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let content_text = obj
            .get("content")
            .map(extract_text_content)
            .unwrap_or_default();

        let tool_info = if !tool_use_id.is_empty() {
            tool_uses.get(tool_use_id).cloned()
        } else {
            None
        };

        if let Some(ref info) = tool_info {
            if is_edit_or_write_tool(&info.name) {
                if let Some(ref p) = info.file_path {
                    files.insert(p.clone());
                }
            }
        }

        let is_read_or_edit = tool_info.as_ref().is_some_and(|info| {
            is_read_or_search_tool(&info.name) || is_edit_or_write_tool(&info.name)
        });

        // Determine if this tool_result counts as failure
        let counts_as_failure = if is_read_or_edit {
            // Never flag results of read/search/edit tools unless is_error == true
            is_error
        } else if let Some(ref info) = tool_info {
            if is_error {
                true
            } else if is_command_tool(&info.name) {
                content_text.lines().any(is_failure_line)
            } else {
                false
            }
        } else if is_error {
            true
        } else if last_cmd.is_some() {
            content_text.lines().any(is_failure_line)
        } else {
            false
        };

        if counts_as_failure {
            let err_line = extract_primary_error_line(&content_text);
            if !err_line.is_empty() {
                let cmd = tool_info
                    .as_ref()
                    .and_then(|i| i.command.clone())
                    .or_else(|| last_cmd.clone())
                    .unwrap_or_else(|| "command".to_string());
                commands.push(FailedCommand {
                    command: cmd,
                    error_line: err_line.clone(),
                });
                last_errors.push(err_line);
            }
        }
        return;
    }

    // Assistant message text
    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("");
    if role == "assistant" || item_type == "assistant" {
        if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
            if !text.trim().is_empty() {
                *last_assistant = Some(text.trim().to_string());
            }
        }
    } else if item_type == "text" {
        if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
            if !text.trim().is_empty() {
                *last_assistant = Some(text.trim().to_string());
            }
        }
    }

    // Recurse into message object if present
    if let Some(msg) = obj.get("message") {
        extract_from_json(
            msg,
            tool_uses,
            last_cmd,
            commands,
            files,
            last_errors,
            last_assistant,
        );
    }

    // Recurse into content array if present
    if let Some(content) = obj.get("content") {
        if let Some(arr) = content.as_array() {
            for item in arr {
                extract_from_json(
                    item,
                    tool_uses,
                    last_cmd,
                    commands,
                    files,
                    last_errors,
                    last_assistant,
                );
            }
        } else if let Some(s) = content.as_str() {
            if (role == "assistant" || item_type == "assistant") && !s.trim().is_empty() {
                *last_assistant = Some(s.trim().to_string());
            }
        }
    }
}

fn parse_plain_text(lines: &[&str], parsed: &mut ParsedTranscript) {
    let mut current_cmd: Option<String> = None;
    let mut files = HashSet::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Orchestrator tags:
        // [failure] / [error]
        let failure_candidate = trimmed
            .strip_prefix("[failure]")
            .or_else(|| trimmed.strip_prefix("[error]"))
            .map(|r| r.trim_start_matches(':').trim());

        if let Some(fail_text) = failure_candidate {
            if !fail_text.is_empty() {
                let first_line = fail_text.lines().next().unwrap_or(fail_text);
                let capped = truncate_str(first_line.trim(), 300);
                parsed.orchestrator_failures.push(capped.clone());
                let cmd = current_cmd.clone().unwrap_or_else(|| "command".to_string());
                parsed.tried_and_failed.push(FailedCommand {
                    command: cmd,
                    error_line: capped.clone(),
                });
                parsed.last_distinct_errors.push(capped);
            }
            continue;
        }

        // [tool] T (status): S
        if let Some(caps) = tool_line_regex().captures(trimmed) {
            let tool_name = caps.get(1).map_or("", |m| m.as_str());
            let status = caps.get(2).map_or("", |m| m.as_str()).to_lowercase();
            let summary = caps.get(3).map_or("", |m| m.as_str()).trim();

            if is_command_tool(tool_name) {
                current_cmd = Some(summary.to_string());
                if status == "failed" || status == "error" {
                    let err = format!("{tool_name} failed: {summary}");
                    parsed.tried_and_failed.push(FailedCommand {
                        command: summary.to_string(),
                        error_line: err.clone(),
                    });
                    parsed.last_distinct_errors.push(err);
                }
            } else if is_edit_or_write_tool(tool_name) {
                let path = summary.split_whitespace().next().unwrap_or(summary);
                files.insert(path.to_string());
            }
            continue;
        }

        // [assistant] X / [summary] X
        let assistant_candidate = trimmed
            .strip_prefix("[assistant]")
            .or_else(|| trimmed.strip_prefix("[summary]"))
            .map(|r| r.trim_start_matches(':').trim());

        if let Some(asst_text) = assistant_candidate {
            if !asst_text.is_empty() {
                parsed.last_assistant_msg = Some(asst_text.to_string());
            }
            continue;
        }

        // $ cmd or > cmd
        if let Some(cmd) = trimmed
            .strip_prefix("$ ")
            .or_else(|| trimmed.strip_prefix("> "))
        {
            current_cmd = Some(cmd.trim().to_string());
        } else if is_failure_line(trimmed) {
            let cmd = current_cmd.clone().unwrap_or_else(|| "command".to_string());
            parsed.tried_and_failed.push(FailedCommand {
                command: cmd,
                error_line: trimmed.to_string(),
            });
            parsed.last_distinct_errors.push(trimmed.to_string());
        } else if trimmed.starts_with("Edit ") || trimmed.starts_with("Writing ") {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 2 {
                files.insert(parts[1].to_string());
            }
        }
    }

    if parsed.last_assistant_msg.is_none() {
        let full_text = lines.join("\n");
        let paragraphs: Vec<&str> = full_text
            .split("\n\n")
            .map(|p| p.trim())
            .filter(|p| {
                !p.is_empty()
                    && !p.starts_with('$')
                    && !p.starts_with('>')
                    && !p.starts_with('[')
                    && !p.lines().any(is_failure_line)
            })
            .collect();

        if let Some(&last_p) = paragraphs.last() {
            parsed.last_assistant_msg = Some(last_p.to_string());
        }
    }

    parsed.edited_files = files.into_iter().collect();
    parsed.edited_files.sort();
    parsed.last_distinct_errors = deduplicate_keep_order(parsed.last_distinct_errors.clone());
    parsed.orchestrator_failures = deduplicate_keep_order(parsed.orchestrator_failures.clone());
}

fn deduplicate_keep_order(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

fn parse_transcript(raw_text: &str) -> ParsedTranscript {
    let mut parsed = ParsedTranscript::default();
    let mut commands = Vec::new();
    let mut last_cmd: Option<String> = None;
    let mut last_errors = Vec::new();
    let mut last_assistant = None;
    let mut files = HashSet::new();
    let mut tool_uses = HashMap::new();

    let lines: Vec<&str> = raw_text.lines().collect();
    let mut json_matched = false;

    for line in &lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            json_matched = true;
            extract_from_json(
                &val,
                &mut tool_uses,
                &mut last_cmd,
                &mut commands,
                &mut files,
                &mut last_errors,
                &mut last_assistant,
            );
        }
    }

    if !json_matched {
        parse_plain_text(&lines, &mut parsed);
    } else {
        parsed.edited_files = files.into_iter().collect();
        parsed.edited_files.sort();
        parsed.tried_and_failed = commands;
        parsed.last_distinct_errors = deduplicate_keep_order(last_errors);
        parsed.last_assistant_msg = last_assistant;
    }

    parsed
}

pub fn build_handoff(root: &Path, store: &Store, opts: &HandoffOptions) -> Result<Handoff> {
    let mut raw_tokens = 0;
    let mut parsed_transcript = ParsedTranscript::default();
    let mut transcript_handle = None;
    let mut footer = String::new();

    if let Some(raw_tr) = opts.transcript {
        if !raw_tr.trim().is_empty() {
            let (capped_tr, _) = cap_transcript(raw_tr);
            let redacted = redact_secrets(&capped_tr);
            raw_tokens = count(&redacted);

            let h = store.put("transcript", opts.session, redacted.as_bytes())?;
            transcript_handle = Some(h.clone());
            footer = format!("[full transcript: {h}]");

            parsed_transcript = parse_transcript(&redacted);
        }
    }

    // 1. ## Goal
    let mut sections = Vec::new();
    if let Some(goal) = opts.goal {
        let trimmed = goal.trim();
        if !trimmed.is_empty() {
            sections.push(HandoffSection {
                title: "Goal".to_string(),
                content: trimmed.to_string(),
            });
        }
    }

    // 2. ## Still failing
    let mut still_failing = Vec::new();
    for err in &parsed_transcript.orchestrator_failures {
        still_failing.push(format!("- {err}"));
    }
    if let Ok(turns) = store.list_turn_states(opts.session) {
        if let Some(latest) = turns.last() {
            if latest.error_count > 0 || latest.top_error_code.is_some() {
                let code_str = latest.top_error_code.as_deref().unwrap_or("unknown");
                still_failing.push(format!(
                    "Errors: {} (top: {})",
                    latest.error_count, code_str
                ));
            }
            if let Ok(Some(prev)) = store.check_oscillation(
                opts.session,
                latest.turn_seq,
                &latest.git_diff_hash,
                &latest.error_signature_hash,
            ) {
                still_failing.push(format!("Oscillation detected: state matches turn {prev}."));
            }
            if let Ok(Some(msg)) =
                store.check_stagnation(opts.session, latest.turn_seq, latest.error_count)
            {
                still_failing.push(format!("Stagnation detected: {msg}"));
            }
        }
    }
    for err in parsed_transcript.last_distinct_errors.iter().take(5) {
        if !parsed_transcript.orchestrator_failures.contains(err) {
            still_failing.push(format!("- {err}"));
        }
    }
    if !still_failing.is_empty() {
        sections.push(HandoffSection {
            title: "Still failing".to_string(),
            content: still_failing.join("\n"),
        });
    }

    // 3. ## Tried and failed
    // Deduplicate commands and errors using Drain template
    let mut tried_and_failed_lines = Vec::new();
    if !parsed_transcript.tried_and_failed.is_empty() {
        // Group by command
        let mut by_cmd: HashMap<String, Vec<String>> = HashMap::new();
        let mut cmd_order = Vec::new();
        for item in &parsed_transcript.tried_and_failed {
            let entry = by_cmd.entry(item.command.clone()).or_insert_with(|| {
                cmd_order.push(item.command.clone());
                Vec::new()
            });
            entry.push(item.error_line.clone());
        }

        for cmd in cmd_order {
            if let Some(err_lines) = by_cmd.get(&cmd) {
                let mut drain = Drain::new(0.5);
                for (i, err) in err_lines.iter().enumerate() {
                    drain.add(i, err);
                }
                for cluster in drain.clusters() {
                    let err_text = if !cluster.example.is_empty() {
                        &cluster.example
                    } else {
                        &cluster.template_text()
                    };
                    let line = if cluster.count > 1 {
                        format!("- `{cmd}`: {err_text} ×{}", cluster.count)
                    } else {
                        format!("- `{cmd}`: {err_text}")
                    };
                    tried_and_failed_lines.push(line);
                }
            }
        }
    }
    if !tried_and_failed_lines.is_empty() {
        sections.push(HandoffSection {
            title: "Tried and failed".to_string(),
            content: tried_and_failed_lines.join("\n"),
        });
    }

    // 4. ## Done so far
    let changes_budget = (opts.budget * 30) / 100;
    let changes_opts = ChangesOptions {
        rev: opts.since,
        budget: changes_budget.max(50),
    };
    if let Ok(c) = changes(root, Some(store), &changes_opts) {
        let trimmed = c.text.trim();
        if !trimmed.is_empty() && trimmed != "clean (no changes)" {
            let filtered_lines: Vec<&str> = if let Some(tp) = opts.transcript_path {
                let p = Path::new(tp);
                let rel_path = if p.is_absolute() {
                    p.strip_prefix(root).ok()
                } else {
                    Some(p)
                };
                let rel_str = rel_path.and_then(|p| p.to_str()).unwrap_or(tp);
                let file_name = p.file_name().and_then(|n| n.to_str()).unwrap_or(tp);

                trimmed
                    .lines()
                    .filter(|line| !line.contains(rel_str) && !line.contains(file_name))
                    .collect()
            } else {
                trimmed.lines().collect()
            };

            let has_actual_changes = filtered_lines.iter().any(|line| {
                let t = line.trim_start();
                t.starts_with('+')
                    || t.starts_with('-')
                    || t.starts_with('A')
                    || t.starts_with('M')
                    || t.starts_with('D')
            });

            let content = filtered_lines.join("\n").trim().to_string();
            if !content.is_empty() && has_actual_changes {
                sections.push(HandoffSection {
                    title: "Done so far".to_string(),
                    content,
                });
            }
        }
    }

    // 5. ## Files touched
    let mut touched_lines = Vec::new();
    for f in &parsed_transcript.edited_files {
        touched_lines.push(format!("- {f}"));
    }
    if let Ok(top_re_read) = store.top_re_read_files(Some(opts.session), 5) {
        for (f, count) in top_re_read {
            if !parsed_transcript.edited_files.contains(&f) {
                touched_lines.push(format!("- {f} (read {count}x)"));
            }
        }
    }
    if !touched_lines.is_empty() {
        sections.push(HandoffSection {
            title: "Files touched".to_string(),
            content: touched_lines.join("\n"),
        });
    }

    // 6. ## Last agent message
    if let Some(ref msg) = parsed_transcript.last_assistant_msg {
        let msg_budget = ((opts.budget * 15) / 100).max(20);
        let lines: Vec<String> = msg.lines().map(|s| s.to_string()).collect();
        let fitted = fit_lines(&lines, msg_budget);
        if !fitted.trim().is_empty() {
            sections.push(HandoffSection {
                title: "Last agent message".to_string(),
                content: fitted.trim().to_string(),
            });
        }
    }

    // Budget fitting
    // Render markdown and drop from the bottom when over budget, never dropping 1-3.
    let assemble = |secs: &[HandoffSection], foot: &str| -> String {
        let mut md = String::new();
        for s in secs {
            md.push_str(&format!("## {}\n{}\n\n", s.title, s.content));
        }
        if !foot.is_empty() {
            md.push_str(foot);
            md.push('\n');
        }
        md.trim_end().to_string()
    };

    let mut current_markdown = assemble(&sections, &footer);
    let mut current_tokens = count(&current_markdown);

    // Drop optional sections from the end (never drop first 3 if present)
    let min_keep = sections
        .iter()
        .take_while(|s| {
            s.title == "Goal" || s.title == "Still failing" || s.title == "Tried and failed"
        })
        .count();

    while current_tokens > opts.budget && sections.len() > min_keep {
        sections.pop();
        current_markdown = assemble(&sections, &footer);
        current_tokens = count(&current_markdown);
    }

    // If still over budget, fit lines in Tried and failed or Still failing
    if current_tokens > opts.budget {
        let num_secs = sections.len().max(1);
        for idx in (0..sections.len()).rev() {
            if current_tokens <= opts.budget {
                break;
            }
            let lines: Vec<String> = sections[idx]
                .content
                .lines()
                .map(|s| s.to_string())
                .collect();
            let target_sub_budget = (opts.budget / num_secs).max(15);
            sections[idx].content = fit_lines(&lines, target_sub_budget);
            current_markdown = assemble(&sections, &footer);
            current_tokens = count(&current_markdown);
        }
    }

    // If still over budget, truncate last section line-wise
    if current_tokens > opts.budget {
        while current_tokens > opts.budget && !sections.is_empty() {
            let last_idx = sections.len() - 1;
            let lines: Vec<&str> = sections[last_idx].content.lines().collect();
            if lines.len() <= 1 {
                if sections.len() > 1 {
                    sections.pop();
                } else {
                    break;
                }
            } else {
                sections[last_idx].content = lines[..lines.len() - 1].join("\n");
            }
            current_markdown = assemble(&sections, &footer);
            current_tokens = count(&current_markdown);
        }
    }

    // As a last resort, hard-truncate at a char boundary keeping the footer
    if current_tokens > opts.budget {
        let body = assemble(&sections, "");
        let mut low = 0;
        let mut high = body.len();
        let mut best_body = "";

        while low <= high {
            let mut mid = (low + high) / 2;
            while !body.is_char_boundary(mid) && mid > 0 {
                mid -= 1;
            }
            let candidate_body = &body[..mid];
            let candidate_md = if footer.is_empty() {
                candidate_body.trim_end().to_string()
            } else if candidate_body.trim().is_empty() {
                footer.clone()
            } else {
                format!("{}\n\n{}", candidate_body.trim_end(), footer)
            };

            if count(&candidate_md) <= opts.budget {
                best_body = candidate_body;
                low = mid + 1;
                while low <= high && !body.is_char_boundary(low) {
                    low += 1;
                }
            } else {
                if mid == 0 {
                    break;
                }
                high = mid - 1;
            }
        }

        current_markdown = if footer.is_empty() {
            best_body.trim_end().to_string()
        } else if best_body.trim().is_empty() {
            footer.clone()
        } else {
            format!("{}\n\n{}", best_body.trim_end(), footer)
        };
        current_tokens = count(&current_markdown);

        // Absolute safeguard if even footer alone exceeds budget
        if current_tokens > opts.budget {
            let mut cut = current_markdown.len();
            while count(&current_markdown[..cut]) > opts.budget && cut > 0 {
                cut -= 1;
                while !current_markdown.is_char_boundary(cut) && cut > 0 {
                    cut -= 1;
                }
            }
            current_markdown = current_markdown[..cut].to_string();
            current_tokens = count(&current_markdown);
        }
    }

    let handoff = Handoff {
        markdown: current_markdown.clone(),
        tokens: current_tokens,
        raw_tokens: if raw_tokens > 0 {
            raw_tokens
        } else {
            current_tokens
        },
        transcript_handle: transcript_handle.clone(),
        sections,
    };

    // Save to store
    let record = SessionHandoffRecord {
        session_id: opts.session.to_string(),
        created_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64,
        budget: opts.budget,
        markdown: handoff.markdown.clone(),
        transcript_handle,
        stats_json: serde_json::to_string(&serde_json::json!({
            "tokens": handoff.tokens,
            "raw_tokens": handoff.raw_tokens,
            "sections": handoff.sections.len(),
        }))
        .unwrap_or_default(),
    };
    let _ = store.save_session_handoff(&record);

    Ok(handoff)
}

pub fn last_handoff(store: &Store, session: &str) -> Result<Option<Handoff>> {
    let Some(rec) = store.get_session_handoff(session)? else {
        return Ok(None);
    };

    let tokens = count(&rec.markdown);
    let stats: serde_json::Value =
        serde_json::from_str(&rec.stats_json).unwrap_or(serde_json::Value::Null);
    let raw_tokens = stats
        .get("raw_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(tokens as u64) as usize;

    Ok(Some(Handoff {
        markdown: rec.markdown,
        tokens,
        raw_tokens,
        transcript_handle: rec.transcript_handle,
        sections: Vec::new(),
    }))
}
