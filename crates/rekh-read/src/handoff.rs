//! `rekh handoff`: compress session state, errors, changes, and transcripts
//! into a concise handoff brief for the next attempt or session.

use crate::changes::{changes, ChangesOptions};
use anyhow::Result;
use rekh_pack::budget::fit_lines;
use rekh_pack::drain::Drain;
use rekh_pack::redactor::redact_secrets;
use rekh_pack::tokens::count;
use rekh_store::{SessionHandoffRecord, Store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024; // 8 MB
const HEAD_BYTES: usize = 1024 * 1024; // 1 MB
const TAIL_BYTES: usize = 7 * 1024 * 1024; // 7 MB

pub struct HandoffOptions<'a> {
    pub session: &'a str,
    pub goal: Option<&'a str>,
    pub transcript: Option<&'a str>,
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
    last_distinct_errors: Vec<String>,
    last_assistant_msg: Option<String>,
}

#[derive(Debug, Clone)]
struct FailedCommand {
    command: String,
    error_line: String,
}

/// Cap transcript input at 8 MB; beyond that keep head 1 MB and tail 7 MB.
fn cap_transcript(text: &str) -> (String, bool) {
    if text.len() <= MAX_TRANSCRIPT_BYTES {
        return (text.to_string(), false);
    }

    let head = &text[..HEAD_BYTES];
    let tail_start = text.len() - TAIL_BYTES;
    let tail = &text[tail_start..];
    let note = "\n\n[... transcript truncated: kept 1 MB head and 7 MB tail ...]\n\n";
    let mut capped = String::with_capacity(HEAD_BYTES + note.len() + TAIL_BYTES);
    capped.push_str(head);
    capped.push_str(note);
    capped.push_str(tail);
    (capped, true)
}

fn extract_from_json(
    val: &serde_json::Value,
    last_cmd: &mut Option<String>,
    commands: &mut Vec<FailedCommand>,
    files: &mut HashSet<String>,
    last_errors: &mut Vec<String>,
    last_assistant: &mut Option<String>,
) {
    // If it's an array of items, iterate
    if let Some(arr) = val.as_array() {
        for item in arr {
            extract_from_json(item, last_cmd, commands, files, last_errors, last_assistant);
        }
        return;
    }

    let obj = match val.as_object() {
        Some(o) => o,
        None => return,
    };

    let item_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");

    // tool_use block
    if item_type == "tool_use" {
        let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(input) = obj.get("input") {
            let name_lower = name.to_lowercase();
            if name_lower.contains("bash")
                || name_lower.contains("exec")
                || name_lower.contains("command")
            {
                if let Some(cmd) = input
                    .get("command")
                    .or_else(|| input.get("cmd"))
                    .and_then(|v| v.as_str())
                {
                    *last_cmd = Some(cmd.trim().to_string());
                }
            } else if name_lower.contains("edit") || name_lower.contains("write") {
                if let Some(path) = input
                    .get("file_path")
                    .or_else(|| input.get("path"))
                    .or_else(|| input.get("filename"))
                    .or_else(|| input.get("file"))
                    .and_then(|v| v.as_str())
                {
                    files.insert(path.trim().to_string());
                }
            }
        }
    }

    // tool_result block
    if item_type == "tool_result" {
        let is_error = obj
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let content_text = obj
            .get("content")
            .and_then(|v| {
                if let Some(s) = v.as_str() {
                    Some(s.to_string())
                } else if let Some(arr) = v.as_array() {
                    let mut parts = Vec::new();
                    for part in arr {
                        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                            parts.push(text);
                        }
                    }
                    Some(parts.join("\n"))
                } else {
                    None
                }
            })
            .unwrap_or_default();

        let has_err_indicator = is_error || is_error_text(&content_text);
        if has_err_indicator {
            let err_line = extract_primary_error_line(&content_text);
            if !err_line.is_empty() {
                let cmd = last_cmd.clone().unwrap_or_else(|| "command".to_string());
                commands.push(FailedCommand {
                    command: cmd,
                    error_line: err_line.clone(),
                });
                last_errors.push(err_line);
            }
        }
    }

    // Assistant message text
    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("");
    if role == "assistant" || item_type == "assistant" {
        if let Some(content) = obj.get("content") {
            if let Some(s) = content.as_str() {
                *last_assistant = Some(s.to_string());
            } else if let Some(arr) = content.as_array() {
                for item in arr {
                    extract_from_json(item, last_cmd, commands, files, last_errors, last_assistant);
                }
            }
        }
        if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
            *last_assistant = Some(text.to_string());
        }
    } else if item_type == "text" {
        if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
            *last_assistant = Some(text.to_string());
        }
    }

    // Process nested content array if present
    if let Some(content) = obj.get("content").and_then(|v| v.as_array()) {
        for item in content {
            extract_from_json(item, last_cmd, commands, files, last_errors, last_assistant);
        }
    }
}

fn is_error_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("error")
        || lower.contains("failed")
        || lower.contains("panic")
        || lower.contains("exception")
        || lower.contains("traceback")
}

fn extract_primary_error_line(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_error_text(trimmed) {
            return trimmed.to_string();
        }
    }
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn parse_plain_text(lines: &[&str], parsed: &mut ParsedTranscript) {
    let mut current_cmd: Option<String> = None;
    let mut files = HashSet::new();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(cmd) = trimmed
            .strip_prefix("$ ")
            .or_else(|| trimmed.strip_prefix("> "))
        {
            current_cmd = Some(cmd.trim().to_string());
        } else if is_error_text(trimmed) {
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

    // Last non-empty paragraph as last message
    let full_text = lines.join("\n");
    let paragraphs: Vec<&str> = full_text
        .split("\n\n")
        .map(|p| p.trim())
        .filter(|p| {
            !p.is_empty() && !p.starts_with('$') && !p.starts_with('>') && !is_error_text(p)
        })
        .collect();

    if let Some(&last_p) = paragraphs.last() {
        parsed.last_assistant_msg = Some(last_p.to_string());
    }

    parsed.edited_files = files.into_iter().collect();
    parsed.edited_files.sort();
    parsed.last_distinct_errors = deduplicate_keep_order(parsed.last_distinct_errors.clone());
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
                &mut last_cmd,
                &mut commands,
                &mut files,
                &mut last_errors,
                &mut last_assistant,
            );
        }
    }

    if !json_matched || (commands.is_empty() && files.is_empty() && last_assistant.is_none()) {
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
            transcript_handle = Some(format!("h:{h}"));
            footer = format!("[full transcript: h:{h}]");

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
        still_failing.push(format!("- {err}"));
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
            sections.push(HandoffSection {
                title: "Done so far".to_string(),
                content: trimmed.to_string(),
            });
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
