use super::*;

pub fn ingest_diagnostics(
    stdout: &str,
    stderr: &str,
    cmd: &str,
    root: &Path,
) -> Vec<CompilerDiagnosticItem> {
    let mut items = parse_cargo_json(stdout, root);
    if items.is_empty() && stderr.contains("\"reason\":\"compiler-message\"") {
        items = parse_cargo_json(stderr, root);
    }
    if items.is_empty() {
        let trimmed = stdout.trim_start();
        if trimmed.contains("\"runs\"") && trimmed.starts_with('{') {
            items = parse_sarif(stdout, root);
        } else if trimmed.starts_with('[') {
            items = parse_eslint_json(stdout, root);
        }
    }
    if items.is_empty() {
        let combined = scout_pack::ansi::clean(&format!("{stdout}\n{stderr}"));
        if cmd.contains("dotnet") || cmd.contains("msbuild") {
            items = parse_dotnet_build(&combined, root);
        } else if cmd.starts_with("go ") {
            items = parse_go_build(&combined, root);
        }
    }

    if items.is_empty() {
        // Fall back to human-readable parser in scout_shell::parsers
        let combined = scout_pack::ansi::clean(&format!("{stdout}\n{stderr}"));
        let parsed = crate::parsers::parse(cmd, &combined);
        for diag in parsed.diagnostics {
            let file_path = match diag.file {
                Some(ref f) => {
                    let p = Path::new(f);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        root.join(p)
                    }
                }
                None => continue,
            };

            let byte_span = if let (Some(l), Some(c)) = (diag.line, diag.col) {
                if let Ok(content) = fs::read_to_string(&file_path) {
                    line_col_to_byte_offset(&content, l as usize, c as usize).map(|o| (o, o))
                } else {
                    None
                }
            } else {
                None
            };

            items.push(CompilerDiagnosticItem {
                file: file_path,
                line: diag.line.map(|l| l as usize),
                col: diag.col.map(|c| c as usize),
                byte_span,
                code: diag.code,
                severity: diag.severity,
                message: diag.message,
                suggestions: Vec::new(),
            });
        }
    }

    items
}

/// Parse cargo check --message-format=json NDJSON stream.
pub fn parse_cargo_json(stdout: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    let mut items = Vec::new();

    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }

        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };

        if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
            continue;
        }

        let Some(msg) = v.get("message") else {
            continue;
        };
        let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("");
        let severity = match level {
            "error" => Severity::Error,
            "warning" => Severity::Warning,
            _ => continue,
        };

        let message_text = msg
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let code = msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(|c| c.as_str())
            .map(str::to_string);

        let mut primary_span = None;
        let mut primary_file = None;
        let mut line_no = None;
        let mut col_no = None;

        if let Some(spans) = msg.get("spans").and_then(|s| s.as_array()) {
            for span in spans {
                let is_primary = span
                    .get("is_primary")
                    .and_then(|p| p.as_bool())
                    .unwrap_or(false);
                if is_primary {
                    if let Some(f) = span.get("file_name").and_then(|f| f.as_str()) {
                        let p = Path::new(f);
                        primary_file = Some(if p.is_absolute() {
                            p.to_path_buf()
                        } else {
                            root.join(p)
                        });
                    }
                    let byte_start = span
                        .get("byte_start")
                        .and_then(|b| b.as_u64())
                        .map(|b| b as usize);
                    let byte_end = span
                        .get("byte_end")
                        .and_then(|b| b.as_u64())
                        .map(|b| b as usize);
                    if let (Some(s), Some(e)) = (byte_start, byte_end) {
                        primary_span = Some((s, e));
                    }
                    line_no = span
                        .get("line_start")
                        .and_then(|l| l.as_u64())
                        .map(|l| l as usize);
                    col_no = span
                        .get("column_start")
                        .and_then(|c| c.as_u64())
                        .map(|c| c as usize);
                    break;
                }
            }
        }

        let Some(file_path) = primary_file else {
            continue;
        };

        // Harvest children suggestions
        let mut suggestions = Vec::new();
        if let Some(children) = msg.get("children").and_then(|c| c.as_array()) {
            for child in children {
                let child_msg = child
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string);
                if let Some(spans) = child.get("spans").and_then(|s| s.as_array()) {
                    for span in spans {
                        let app = span
                            .get("suggestion_applicability")
                            .and_then(|a| a.as_str());
                        let applicability = match app {
                            Some("MachineApplicable") => SuggestionApplicability::MachineApplicable,
                            Some("MaybeIncorrect") => SuggestionApplicability::MaybeIncorrect,
                            Some("HasPlaceholders") => SuggestionApplicability::HasPlaceholders,
                            _ => SuggestionApplicability::Unspecified,
                        };

                        let repl = span.get("suggested_replacement").and_then(|r| r.as_str());
                        let span_file = span.get("file_name").and_then(|f| f.as_str()).map(|f| {
                            let p = Path::new(f);
                            if p.is_absolute() {
                                p.to_path_buf()
                            } else {
                                root.join(p)
                            }
                        });
                        let byte_start = span
                            .get("byte_start")
                            .and_then(|b| b.as_u64())
                            .map(|b| b as usize);
                        let byte_end = span
                            .get("byte_end")
                            .and_then(|b| b.as_u64())
                            .map(|b| b as usize);

                        if let (Some(r), Some(f), Some(s), Some(e)) =
                            (repl, span_file, byte_start, byte_end)
                        {
                            suggestions.push(CompilerSuggestion {
                                file: f,
                                byte_span: (s, e),
                                replacement: r.to_string(),
                                applicability,
                                message: child_msg.clone(),
                            });
                        }
                    }
                }
            }
        }

        items.push(CompilerDiagnosticItem {
            file: file_path,
            line: line_no,
            col: col_no,
            byte_span: primary_span,
            code,
            severity,
            message: message_text,
            suggestions,
        });
    }

    items
}

/// Convert 1-indexed (line, col) to 0-based byte offset in a UTF-8 buffer.
pub fn line_col_to_byte_offset(content: &str, line: usize, col: usize) -> Option<usize> {
    if line == 0 || col == 0 {
        return None;
    }
    let mut current_line = 1;
    let mut current_byte = 0;

    for (i, b) in content.as_bytes().iter().enumerate() {
        if current_line == line {
            let line_slice = &content[current_byte..];
            let char_offset = line_slice
                .chars()
                .take(col.saturating_sub(1))
                .map(|c| c.len_utf8())
                .sum::<usize>();
            return Some((current_byte + char_offset).min(content.len()));
        }
        if *b == b'\n' {
            current_line += 1;
            current_byte = i + 1;
        }
    }

    if current_line == line {
        let line_slice = &content[current_byte..];
        let char_offset = line_slice
            .chars()
            .take(col.saturating_sub(1))
            .map(|c| c.len_utf8())
            .sum::<usize>();
        return Some((current_byte + char_offset).min(content.len()));
    }
    None
}

// =========================================================================
// Channel 1: Compiler Machine-Applicable Suggestions & Reverse Splicing
// =========================================================================

pub fn harvest_channel_1_suggestions(diagnostics: &[CompilerDiagnosticItem]) -> Vec<AppliedFix> {
    let mut fixes = Vec::new();
    for diag in diagnostics {
        for s in &diag.suggestions {
            if s.applicability == SuggestionApplicability::MachineApplicable {
                fixes.push(AppliedFix {
                    file: s.file.clone(),
                    start_byte: s.byte_span.0,
                    end_byte: s.byte_span.1,
                    replacement: s.replacement.clone(),
                    strategy: HealStrategy::CompilerMachineApplicable,
                    diagnostic_code: diag.code.clone(),
                    description: s.message.clone().or_else(|| Some(diag.message.clone())),
                });
            }
        }
    }
    fixes
}

/// Apply a sequence of edits to a byte buffer descending by start byte,
/// automatically discarding overlapping edits to prevent offset drift and AST corruption.
pub fn apply_edits_to_buffer(source: &mut Vec<u8>, mut edits: Vec<AppliedFix>) -> Vec<AppliedFix> {
    AppliedFix::sort_reverse_offset(&mut edits);

    let mut applied = Vec::new();
    let mut last_start = usize::MAX;

    for edit in edits {
        if edit.end_byte <= last_start
            && edit.end_byte <= source.len()
            && edit.start_byte <= edit.end_byte
        {
            source.splice(
                edit.start_byte..edit.end_byte,
                edit.replacement.as_bytes().iter().cloned(),
            );
            last_start = edit.start_byte;
            applied.push(edit);
        }
    }
    applied
}

// =========================================================================
// Additional ingestion formats: ESLint JSON, SARIF, `dotnet build`, `go build`
// =========================================================================

fn resolve_path(f: &str, root: &Path) -> PathBuf {
    let p = Path::new(f.strip_prefix("file://").unwrap_or(f));
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Convert a UTF-16 code-unit offset (as ESLint reports) into a UTF-8 byte offset.
fn utf16_to_byte(content: &str, utf16_off: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte, ch) in content.char_indices() {
        if units >= utf16_off {
            return Some(byte);
        }
        units += ch.len_utf16();
    }
    (units >= utf16_off).then_some(content.len())
}

/// Parse `eslint -f json` output, turning each message's `fix` into a machine-applicable suggestion.
pub fn parse_eslint_json(stdout: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    let Ok(serde_json::Value::Array(files)) = serde_json::from_str::<serde_json::Value>(stdout)
    else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for f in files {
        let Some(path) = f.get("filePath").and_then(|p| p.as_str()) else {
            continue;
        };
        let file = resolve_path(path, root);
        let content = fs::read_to_string(&file).unwrap_or_default();
        for m in f
            .get("messages")
            .and_then(|m| m.as_array())
            .into_iter()
            .flatten()
        {
            let severity = match m.get("severity").and_then(|s| s.as_u64()) {
                Some(2) => Severity::Error,
                Some(1) => Severity::Warning,
                _ => continue,
            };
            let line = m.get("line").and_then(|l| l.as_u64()).map(|l| l as usize);
            let col = m.get("column").and_then(|l| l.as_u64()).map(|l| l as usize);
            let byte_span = match (line, col) {
                (Some(l), Some(c)) => line_col_to_byte_offset(&content, l, c).map(|o| (o, o)),
                _ => None,
            };
            let mut suggestions = Vec::new();
            if let Some(fix) = m.get("fix") {
                let range = fix.get("range").and_then(|r| r.as_array());
                let text = fix.get("text").and_then(|t| t.as_str());
                if let (Some(r), Some(text)) = (range, text) {
                    if let (Some(s), Some(e)) = (
                        r.first().and_then(|v| v.as_u64()),
                        r.get(1).and_then(|v| v.as_u64()),
                    ) {
                        if let (Some(bs), Some(be)) = (
                            utf16_to_byte(&content, s as usize),
                            utf16_to_byte(&content, e as usize),
                        ) {
                            suggestions.push(CompilerSuggestion {
                                file: file.clone(),
                                byte_span: (bs, be),
                                replacement: text.to_string(),
                                applicability: SuggestionApplicability::MachineApplicable,
                                message: m
                                    .get("message")
                                    .and_then(|x| x.as_str())
                                    .map(str::to_string),
                            });
                        }
                    }
                }
            }
            items.push(CompilerDiagnosticItem {
                file: file.clone(),
                line,
                col,
                byte_span,
                code: m.get("ruleId").and_then(|r| r.as_str()).map(str::to_string),
                severity,
                message: m
                    .get("message")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                suggestions,
            });
        }
    }
    items
}

/// Parse a SARIF 2.1.0 log, including `fixes[].artifactChanges[].replacements[]`.
pub fn parse_sarif(text: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for run in v
        .get("runs")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
    {
        for res in run
            .get("results")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
        {
            let severity = match res
                .get("level")
                .and_then(|l| l.as_str())
                .unwrap_or("warning")
            {
                "error" => Severity::Error,
                "warning" => Severity::Warning,
                _ => continue,
            };
            let loc = res.pointer("/locations/0/physicalLocation");
            let Some(uri) = loc
                .and_then(|l| l.pointer("/artifactLocation/uri"))
                .and_then(|u| u.as_str())
            else {
                continue;
            };
            let file = resolve_path(uri, root);
            let content = fs::read_to_string(&file).unwrap_or_default();
            let line = loc
                .and_then(|l| l.pointer("/region/startLine"))
                .and_then(|x| x.as_u64())
                .map(|x| x as usize);
            let col = loc
                .and_then(|l| l.pointer("/region/startColumn"))
                .and_then(|x| x.as_u64())
                .map(|x| x as usize);
            let byte_span = match (line, col) {
                (Some(l), Some(c)) => line_col_to_byte_offset(&content, l, c).map(|o| (o, o)),
                _ => None,
            };

            let mut suggestions = Vec::new();
            for fix in res
                .get("fixes")
                .and_then(|f| f.as_array())
                .into_iter()
                .flatten()
            {
                for change in fix
                    .get("artifactChanges")
                    .and_then(|c| c.as_array())
                    .into_iter()
                    .flatten()
                {
                    let Some(cu) = change
                        .pointer("/artifactLocation/uri")
                        .and_then(|u| u.as_str())
                    else {
                        continue;
                    };
                    let cfile = resolve_path(cu, root);
                    let ccontent = fs::read_to_string(&cfile).unwrap_or_default();
                    for rep in change
                        .get("replacements")
                        .and_then(|r| r.as_array())
                        .into_iter()
                        .flatten()
                    {
                        let region = rep.get("deletedRegion");
                        let get = |k: &str| {
                            region
                                .and_then(|r| r.get(k))
                                .and_then(|x| x.as_u64())
                                .map(|x| x as usize)
                        };
                        let span = if let (Some(off), Some(len)) =
                            (get("charOffset"), get("charLength"))
                        {
                            Some((off, off + len))
                        } else if let (Some(sl), Some(sc)) = (get("startLine"), get("startColumn"))
                        {
                            let el = get("endLine").unwrap_or(sl);
                            let ec = get("endColumn").unwrap_or(sc);
                            line_col_to_byte_offset(&ccontent, sl, sc)
                                .zip(line_col_to_byte_offset(&ccontent, el, ec))
                        } else {
                            None
                        };
                        if let Some(span) = span {
                            suggestions.push(CompilerSuggestion {
                                file: cfile.clone(),
                                byte_span: span,
                                replacement: rep
                                    .pointer("/insertedContent/text")
                                    .and_then(|t| t.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                applicability: SuggestionApplicability::MachineApplicable,
                                message: fix
                                    .pointer("/description/text")
                                    .and_then(|t| t.as_str())
                                    .map(str::to_string),
                            });
                        }
                    }
                }
            }
            items.push(CompilerDiagnosticItem {
                file,
                line,
                col,
                byte_span,
                code: res
                    .get("ruleId")
                    .and_then(|r| r.as_str())
                    .map(str::to_string),
                severity,
                message: res
                    .pointer("/message/text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string(),
                suggestions,
            });
        }
    }
    items
}

/// Parse MSBuild/`dotnet build` lines: `path(line,col): error CS0246: message [proj]`.
pub fn parse_dotnet_build(text: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"^\s*(.+?)\((\d+),(\d+)(?:,\d+,\d+)?\):\s*(error|warning)\s+([A-Za-z]+\d+):\s*(.*?)(?:\s*\[[^\]]+\])?\s*$",
        )
        .expect("static regex")
    });
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for l in text.lines() {
        let Some(c) = re.captures(l) else { continue };
        if !seen.insert(l.trim().to_string()) {
            continue; // msbuild prints each diagnostic twice (inline + summary)
        }
        let file = resolve_path(&c[1], root);
        let (line, col): (usize, usize) = (c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0));
        let byte_span = fs::read_to_string(&file)
            .ok()
            .and_then(|s| line_col_to_byte_offset(&s, line, col))
            .map(|o| (o, o));
        items.push(CompilerDiagnosticItem {
            file,
            line: Some(line),
            col: Some(col),
            byte_span,
            code: Some(c[5].to_string()),
            severity: if &c[4] == "error" {
                Severity::Error
            } else {
                Severity::Warning
            },
            message: c[6].to_string(),
            suggestions: Vec::new(),
        });
    }
    items
}

/// Parse `go build` / `go vet` lines: `path.go:line:col: message`.
pub fn parse_go_build(text: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"^\s*(\S+?\.go):(\d+):(?:(\d+):)?\s*(.+)$").expect("static regex")
    });
    let mut items = Vec::new();
    for l in text.lines() {
        let Some(c) = re.captures(l) else { continue };
        let file = resolve_path(&c[1], root);
        let line: usize = c[2].parse().unwrap_or(0);
        let col: usize = c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(1);
        let byte_span = fs::read_to_string(&file)
            .ok()
            .and_then(|s| line_col_to_byte_offset(&s, line, col))
            .map(|o| (o, o));
        items.push(CompilerDiagnosticItem {
            file,
            line: Some(line),
            col: Some(col),
            byte_span,
            code: None,
            severity: Severity::Error,
            message: c[4].to_string(),
            suggestions: Vec::new(),
        });
    }
    items
}
