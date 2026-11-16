use anyhow::{anyhow, bail, Result};
use rekh_core::Lang;
use rekh_store::handle_for;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOp {
    Replace,
    ReplaceBody,
    InsertBefore,
    InsertAfter,
    Delete,
}

pub struct SymbolEditRequest<'a> {
    pub target: &'a str, // "path/to/file.rs::Name", "path::Parent::Name", or bare "Name"
    pub op: EditOp,
    pub content: Option<&'a str>, // required for all ops except Delete
    pub expect_handle: Option<&'a str>, // "h:xxxx" the agent saw earlier
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct SymbolEditPlan {
    pub path: String, // workspace-relative
    pub start_byte: usize,
    pub end_byte: usize,
    pub replacement: String,
    pub old_range: (u32, u32), // 1-based lines
    pub new_range: (u32, u32),
    pub new_handle: String, // handle_for(new symbol text)
    pub patched: String,    // full new file content
    pub diff: String,       // unified diff, for --dry-run
}

struct ParsedTarget {
    file_path: Option<PathBuf>,
    parent: Option<String>,
    name: String,
}

fn parse_target(root: &Path, target: &str) -> ParsedTarget {
    let parts: Vec<&str> = target.split("::").collect();
    if parts.len() == 1 {
        ParsedTarget {
            file_path: None,
            parent: None,
            name: parts[0].to_string(),
        }
    } else if parts.len() == 2 {
        let first = parts[0];
        let second = parts[1];
        if is_file_like(root, first) {
            ParsedTarget {
                file_path: Some(PathBuf::from(first)),
                parent: None,
                name: second.to_string(),
            }
        } else {
            ParsedTarget {
                file_path: None,
                parent: Some(first.to_string()),
                name: second.to_string(),
            }
        }
    } else {
        // 3 or more parts: first is file, second is parent, last is name
        let first = parts[0];
        let parent = parts[1];
        let name = parts[parts.len() - 1];
        ParsedTarget {
            file_path: Some(PathBuf::from(first)),
            parent: Some(parent.to_string()),
            name: name.to_string(),
        }
    }
}

fn is_file_like(root: &Path, s: &str) -> bool {
    if s.contains('/') || s.contains('\\') {
        return true;
    }
    if let Some((_, ext)) = s.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 5 {
            return true;
        }
    }
    if root.join(s).exists() {
        return true;
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join(s).exists() {
            return true;
        }
    }
    false
}

pub fn plan_symbol_edit(root: &Path, req: &SymbolEditRequest) -> Result<SymbolEditPlan> {
    if req.op != EditOp::Delete {
        match req.content {
            None => bail!("content is required for {:?} operation", req.op),
            Some(c) if c.trim().is_empty() => {
                bail!("content cannot be empty for {:?} operation", req.op)
            }
            _ => {}
        }
    }

    let parsed = parse_target(root, req.target);
    let (rel_path, target_parent, target_name) = match parsed.file_path {
        Some(fp) => (fp, parsed.parent, parsed.name),
        None => {
            // Bare name or Parent::Name -> look up in store index
            let store = rekh_store::Store::open(root).map_err(|_| {
                anyhow!(
                    "symbol index unavailable; use FILE::SYMBOL syntax to target '{}'",
                    req.target
                )
            })?;
            let conn = store.conn();

            let mut stmt = if parsed.parent.is_some() {
                conn.prepare(
                    "SELECT path, name, kind, line_start, line_end, signature, parent 
                     FROM symbols WHERE name = ?1 AND parent = ?2 ORDER BY path, line_start",
                )
            } else {
                conn.prepare(
                    "SELECT path, name, kind, line_start, line_end, signature, parent 
                     FROM symbols WHERE name = ?1 ORDER BY path, line_start",
                )
            }
            .map_err(|_| {
                anyhow!(
                    "symbol index unavailable; use FILE::SYMBOL syntax to target '{}'",
                    req.target
                )
            })?;

            struct IndexRow {
                path: String,
                line_start: u32,
                signature: String,
                parent: Option<String>,
            }

            let rows_res: Result<Vec<IndexRow>, _> = if let Some(ref p) = parsed.parent {
                stmt.query_map(rusqlite::params![parsed.name, p], |r| {
                    Ok(IndexRow {
                        path: r.get(0)?,
                        line_start: r.get(3)?,
                        signature: r.get(5)?,
                        parent: r.get(6)?,
                    })
                })
                .and_then(|mapped| mapped.collect())
            } else {
                stmt.query_map(rusqlite::params![parsed.name], |r| {
                    Ok(IndexRow {
                        path: r.get(0)?,
                        line_start: r.get(3)?,
                        signature: r.get(5)?,
                        parent: r.get(6)?,
                    })
                })
                .and_then(|mapped| mapped.collect())
            };

            let candidates = rows_res.map_err(|_| {
                anyhow!(
                    "symbol index unavailable; use FILE::SYMBOL syntax to target '{}'",
                    req.target
                )
            })?;

            if candidates.is_empty() {
                bail!("symbol not found: {}", req.target);
            } else if candidates.len() > 1 {
                let mut msg = format!("ambiguous symbol: {}\n", req.target);
                for c in &candidates {
                    msg.push_str(&format!("  {}:{}  {}\n", c.path, c.line_start, c.signature));
                }
                bail!(msg.trim_end().to_string());
            }

            let winner = &candidates[0];
            (
                PathBuf::from(&winner.path),
                winner.parent.clone(),
                parsed.name,
            )
        }
    };

    // Containment check (reject paths outside root and symlink escapes)
    let candidate_path = if rel_path.is_absolute() {
        rel_path.clone()
    } else if root.join(&rel_path).exists() {
        root.join(&rel_path)
    } else if let Ok(cwd) = std::env::current_dir() {
        if cwd.join(&rel_path).exists() {
            cwd.join(&rel_path)
        } else {
            root.join(&rel_path)
        }
    } else {
        root.join(&rel_path)
    };
    if !candidate_path.exists() {
        bail!("file not found: {}", rel_path.display());
    }
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let resolved_path = candidate_path.canonicalize()?;
    if !resolved_path.starts_with(&root_canon) {
        bail!("path is outside the workspace root: {}", rel_path.display());
    }

    let rel_str = resolved_path
        .strip_prefix(&root_canon)
        .unwrap_or(&rel_path)
        .to_string_lossy()
        .to_string();

    let content = std::fs::read_to_string(&resolved_path)?;
    let lang = Lang::from_path(&resolved_path);

    // Extract symbols
    let analysis = crate::symbols::extract_symbols(&rel_str, &content, lang)?;

    let matches: Vec<&crate::symbols::Symbol> = analysis
        .symbols
        .iter()
        .filter(|s| {
            if s.name != target_name {
                return false;
            }
            if let Some(ref p) = target_parent {
                if s.parent.as_deref() != Some(p) {
                    return false;
                }
            }
            true
        })
        .collect();

    if matches.is_empty() {
        let nearest = find_nearest_symbol_names(&analysis.symbols, &target_name, 5);
        if nearest.is_empty() {
            bail!("symbol not found: {}", req.target);
        } else {
            bail!(
                "symbol not found: {}\nNearest symbols in {}: {}",
                req.target,
                rel_str,
                nearest.join(", ")
            );
        }
    } else if matches.len() > 1 {
        let mut msg = format!("ambiguous symbol: {}\n", req.target);
        for s in &matches {
            msg.push_str(&format!("  {}:{}  {}\n", s.path, s.line_start, s.signature));
        }
        bail!(msg.trim_end().to_string());
    }

    let symbol = matches[0];

    // Compute line indices
    let line_info = index_lines(&content);

    // Parse AST to find the node and body node
    let (_symbol_node_range, body_node_range) = find_ast_ranges(&content, lang, symbol);

    // Staleness check
    let bytes = content.as_bytes();
    let sym_line_start_byte = line_info.line_start_byte(symbol.line_start);
    let sym_line_end_byte = line_info.line_end_byte(symbol.line_end);
    let full_symbol_bytes = &bytes[sym_line_start_byte..sym_line_end_byte];
    let full_symbol_handle = handle_for(full_symbol_bytes);

    let body_bytes = body_node_range.map(|(s, e)| &bytes[s..e]);
    let body_handle = body_bytes.map(handle_for);

    if let Some(expect) = req.expect_handle {
        let normalized_expect = if expect.starts_with("h:") {
            expect.to_string()
        } else {
            format!("h:{expect}")
        };

        if req.op == EditOp::ReplaceBody {
            let matched = body_handle.as_ref() == Some(&normalized_expect)
                || full_symbol_handle == normalized_expect;
            if !matched {
                let found = body_handle
                    .as_deref()
                    .unwrap_or(full_symbol_handle.as_str());
                bail!(
                    "symbol changed since it was read (expected {}, found {})",
                    normalized_expect,
                    found
                );
            }
        } else {
            let matched = full_symbol_handle == normalized_expect
                || body_handle.as_ref() == Some(&normalized_expect);
            if !matched {
                bail!(
                    "symbol changed since it was read (expected {}, found {})",
                    normalized_expect,
                    full_symbol_handle
                );
            }
        }
    }

    // Determine target indentation
    let target_line = line_info.get_line(symbol.line_start);
    let target_indent = target_line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect::<String>();

    let nl = if line_info.is_crlf { "\r\n" } else { "\n" };

    let lines_vec: Vec<&str> = content.lines().collect();
    let ext_start = leading_trivia_start(&lines_vec, symbol.line_start, lang);
    let ext_start_byte = line_info.line_start_byte(ext_start);

    // Compute span and replacement
    let (start_byte, end_byte, replacement, old_range, new_range) = match req.op {
        EditOp::ReplaceBody => {
            let (body_node_start, body_node_end) = body_node_range.ok_or_else(|| {
                anyhow!(
                    "replace-body not supported for {}; use --op replace",
                    symbol.kind
                )
            })?;

            let raw_content = req.content.unwrap_or("");
            let unit = detect_indent_unit(&line_info, symbol, body_node_range, lang);
            let formatted_body =
                format_body_replacement(raw_content, &target_indent, &unit, lang, nl);

            let (body_start, body_end) = if lang == Lang::Python || lang == Lang::Ruby {
                let body_start_line = line_info.line_at_byte(body_node_start);
                if body_start_line == symbol.line_start {
                    bail!("replace-body not supported for single-line bodies; use --op replace");
                }
                let span_start = line_info.line_start_byte(body_start_line);
                (span_start, body_node_end)
            } else {
                (body_node_start, body_node_end)
            };

            let old_body_lines = line_info.count_lines_in_span(body_start, body_end);
            let new_body_lines = formatted_body.lines().count().max(1) as u32;
            let end_line = symbol.line_start
                + (symbol.line_end - symbol.line_start + new_body_lines)
                    .saturating_sub(old_body_lines);

            (
                body_start,
                body_end,
                formatted_body,
                (symbol.line_start, symbol.line_end),
                (symbol.line_start, end_line.max(symbol.line_start)),
            )
        }
        EditOp::Replace => {
            let raw_content = req.content.unwrap_or("");
            let replace_from_ext = content_starts_with_trivia(raw_content, lang);
            let rep_start_line = if replace_from_ext {
                ext_start
            } else {
                symbol.line_start
            };
            let rep_start_byte = line_info.line_start_byte(rep_start_line);

            let reindented = reindent_content(raw_content, &target_indent, nl);
            let rep_lines = reindented.lines().count().max(1) as u32;
            let new_end = rep_start_line + rep_lines - 1;

            let mut rep = reindented;
            if line_info.has_trailing_newline_at(symbol.line_end) && !rep.ends_with('\n') {
                rep.push_str(nl);
            }

            (
                rep_start_byte,
                sym_line_end_byte,
                rep,
                (rep_start_line, symbol.line_end),
                (rep_start_line, new_end),
            )
        }
        EditOp::Delete => {
            // Delete symbol and remove one adjacent blank line
            let mut del_start = ext_start_byte;
            let mut del_end = sym_line_end_byte;

            // Check if next line is blank
            if symbol.line_end < line_info.total_lines {
                let next_line = line_info.get_line(symbol.line_end + 1);
                if next_line.trim().is_empty() {
                    del_end = line_info.line_end_byte(symbol.line_end + 1);
                }
            } else if ext_start > 1 {
                let prev_line = line_info.get_line(ext_start - 1);
                if prev_line.trim().is_empty() {
                    del_start = line_info.line_start_byte(ext_start - 1);
                }
            }

            (
                del_start,
                del_end,
                String::new(),
                (ext_start, symbol.line_end),
                (ext_start, ext_start.saturating_sub(1)),
            )
        }
        EditOp::InsertBefore => {
            let raw_content = req.content.unwrap_or("");
            let reindented = reindent_content(raw_content, &target_indent, nl);
            let rep_lines = reindented.lines().count().max(1) as u32;

            let rep = format!("{}{}{}", reindented, nl, nl);
            (
                ext_start_byte,
                ext_start_byte,
                rep,
                (ext_start, symbol.line_end),
                (ext_start, ext_start + rep_lines - 1),
            )
        }
        EditOp::InsertAfter => {
            let raw_content = req.content.unwrap_or("");
            let reindented = reindent_content(raw_content, &target_indent, nl);
            let rep_lines = reindented.lines().count().max(1) as u32;

            // Insert after symbol's line end
            let insert_pt = sym_line_end_byte;
            let has_following_blank = if symbol.line_end < line_info.total_lines {
                line_info.get_line(symbol.line_end + 1).trim().is_empty()
            } else {
                false
            };

            let rep = if has_following_blank {
                format!("{}{}{}", reindented, nl, nl)
            } else {
                format!("{}{}{}", nl, reindented, nl)
            };

            let new_start = symbol.line_end + 2;
            (
                insert_pt,
                insert_pt,
                rep,
                (symbol.line_start, symbol.line_end),
                (new_start, new_start + rep_lines - 1),
            )
        }
    };

    // Construct patched file content
    let mut patched = String::with_capacity(content.len() + replacement.len());
    patched.push_str(&content[..start_byte]);
    patched.push_str(&replacement);
    patched.push_str(&content[end_byte..]);

    // Preserve original trailing newline style
    if line_info.ends_with_newline && !patched.is_empty() && !patched.ends_with('\n') {
        patched.push_str(nl);
    } else if !line_info.ends_with_newline && patched.ends_with('\n') && !content.ends_with('\n') {
        if patched.ends_with("\r\n") {
            patched.truncate(patched.len() - 2);
        } else if patched.ends_with('\n') {
            patched.truncate(patched.len() - 1);
        }
    }

    // Generate diff
    let diff = generate_unified_diff(&rel_str, &content, &patched);

    // Validate AST
    let val = crate::patch::validate_ast_diff(&content, &patched, Some(&diff), lang, req.force);
    if !val.valid {
        let err = val
            .error_message
            .unwrap_or_else(|| "syntax validation failed".to_string());
        bail!("{err}");
    }

    // Compute new handle
    let new_handle = if req.op == EditOp::Delete {
        String::new()
    } else {
        let new_lines = index_lines(&patched);
        let s_byte = new_lines.line_start_byte(new_range.0);
        let e_byte = new_lines.line_end_byte(new_range.1);
        if e_byte >= s_byte && e_byte <= patched.len() {
            handle_for(&patched.as_bytes()[s_byte..e_byte])
        } else {
            handle_for(replacement.as_bytes())
        }
    };

    Ok(SymbolEditPlan {
        path: rel_str,
        start_byte,
        end_byte,
        replacement,
        old_range,
        new_range,
        new_handle,
        patched,
        diff,
    })
}

pub fn leading_trivia_start(lines: &[&str], symbol_line_start: u32, lang: Lang) -> u32 {
    if symbol_line_start <= 1 {
        return symbol_line_start;
    }
    let mut curr = symbol_line_start;
    while curr > 1 {
        let idx = (curr - 2) as usize;
        if idx >= lines.len() {
            break;
        }
        let line = lines[idx];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }

        match lang {
            Lang::Rust => {
                // Line doc comments
                if trimmed.starts_with("///") || trimmed.starts_with("//!") {
                    curr -= 1;
                    continue;
                }
                // Single line block doc
                if trimmed.starts_with("/**") && trimmed.ends_with("*/") {
                    curr -= 1;
                    continue;
                }
                // Multi-line block doc ending at idx
                if trimmed.ends_with("*/") {
                    let mut k = idx;
                    let mut doc_start = None;
                    while !lines[k].trim().is_empty() {
                        let t = lines[k].trim();
                        if t.starts_with("/**") {
                            doc_start = Some(k);
                            break;
                        }
                        if t.starts_with("/*") {
                            break;
                        }
                        if k == 0 {
                            break;
                        }
                        k -= 1;
                    }
                    if let Some(s) = doc_start {
                        curr = (s + 1) as u32;
                        continue;
                    }
                }
                // Attribute: #[...] or #![...] (single or multi-line)
                let mut matched_attr = false;
                let mut k = idx;
                loop {
                    let t = lines[k].trim();
                    if (t.starts_with("#[") || t.starts_with("#![") || t.starts_with("#[!"))
                        && is_balanced_rust_attribute(lines, k, idx)
                    {
                        curr = (k + 1) as u32;
                        matched_attr = true;
                        break;
                    }
                    if k == 0 || lines[k].trim().is_empty() {
                        break;
                    }
                    k -= 1;
                }
                if matched_attr {
                    continue;
                }

                // Plain // or other content in Rust is not trivia
                break;
            }
            Lang::Python => {
                // @decorator lines (and continuation lines)
                let mut matched_dec = false;
                let mut k = idx;
                loop {
                    if lines[k].trim().starts_with('@') && is_balanced_decorator(lines, k, idx) {
                        curr = (k + 1) as u32;
                        matched_dec = true;
                        break;
                    }
                    if k == 0 || lines[k].trim().is_empty() {
                        break;
                    }
                    k -= 1;
                }
                if matched_dec {
                    continue;
                }
                break;
            }
            Lang::TypeScript
            | Lang::Tsx
            | Lang::JavaScript
            | Lang::Java
            | Lang::Kotlin
            | Lang::Php => {
                if trimmed.starts_with("///") {
                    curr -= 1;
                    continue;
                }
                if trimmed.starts_with("/**") && trimmed.ends_with("*/") {
                    curr -= 1;
                    continue;
                }
                if trimmed.ends_with("*/") {
                    let mut k = idx;
                    let mut doc_start = None;
                    while !lines[k].trim().is_empty() {
                        let t = lines[k].trim();
                        if t.starts_with("/**") {
                            doc_start = Some(k);
                            break;
                        }
                        if t.starts_with("/*") {
                            break;
                        }
                        if k == 0 {
                            break;
                        }
                        k -= 1;
                    }
                    if let Some(s) = doc_start {
                        curr = (s + 1) as u32;
                        continue;
                    }
                }
                // @Decorator / @Annotation
                let mut matched_dec = false;
                let mut k = idx;
                loop {
                    if lines[k].trim().starts_with('@') && is_balanced_decorator(lines, k, idx) {
                        curr = (k + 1) as u32;
                        matched_dec = true;
                        break;
                    }
                    if k == 0 || lines[k].trim().is_empty() {
                        break;
                    }
                    k -= 1;
                }
                if matched_dec {
                    continue;
                }
                break;
            }
            Lang::CSharp => {
                if trimmed.starts_with("///") {
                    curr -= 1;
                    continue;
                }
                if trimmed.starts_with("/**") && trimmed.ends_with("*/") {
                    curr -= 1;
                    continue;
                }
                if trimmed.ends_with("*/") {
                    let mut k = idx;
                    let mut doc_start = None;
                    while !lines[k].trim().is_empty() {
                        let t = lines[k].trim();
                        if t.starts_with("/**") {
                            doc_start = Some(k);
                            break;
                        }
                        if t.starts_with("/*") {
                            break;
                        }
                        if k == 0 {
                            break;
                        }
                        k -= 1;
                    }
                    if let Some(s) = doc_start {
                        curr = (s + 1) as u32;
                        continue;
                    }
                }
                // [Attribute] lines
                let mut matched_attr = false;
                let mut k = idx;
                loop {
                    if lines[k].trim().starts_with('[')
                        && is_balanced_csharp_attribute(lines, k, idx)
                    {
                        curr = (k + 1) as u32;
                        matched_attr = true;
                        break;
                    }
                    if k == 0 || lines[k].trim().is_empty() {
                        break;
                    }
                    k -= 1;
                }
                if matched_attr {
                    continue;
                }
                break;
            }
            Lang::Go | Lang::C | Lang::Cpp => {
                if trimmed.starts_with("//") {
                    curr -= 1;
                    continue;
                }
                if trimmed.starts_with("/*") && trimmed.ends_with("*/") {
                    curr -= 1;
                    continue;
                }
                if trimmed.ends_with("*/") {
                    let mut k = idx;
                    let mut block_start = None;
                    while !lines[k].trim().is_empty() {
                        let t = lines[k].trim();
                        if t.starts_with("/*") {
                            block_start = Some(k);
                            break;
                        }
                        if k == 0 {
                            break;
                        }
                        k -= 1;
                    }
                    if let Some(s) = block_start {
                        curr = (s + 1) as u32;
                        continue;
                    }
                }
                break;
            }
            Lang::Ruby => {
                if trimmed.starts_with('#') {
                    curr -= 1;
                    continue;
                }
                break;
            }
            Lang::Other => {
                break;
            }
        }
    }
    curr
}

fn content_starts_with_trivia(content: &str, lang: Lang) -> bool {
    let trimmed = content
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim())
        .unwrap_or("");
    if trimmed.is_empty() {
        return false;
    }
    match lang {
        Lang::Rust => {
            trimmed.starts_with("#[")
                || trimmed.starts_with("#![")
                || trimmed.starts_with("#[!")
                || trimmed.starts_with("///")
                || trimmed.starts_with("//!")
                || trimmed.starts_with("/**")
        }
        Lang::Python => trimmed.starts_with('@'),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::Java | Lang::Kotlin | Lang::Php => {
            trimmed.starts_with('@') || trimmed.starts_with("/**") || trimmed.starts_with("///")
        }
        Lang::CSharp => {
            trimmed.starts_with('[') || trimmed.starts_with("/**") || trimmed.starts_with("///")
        }
        Lang::Go | Lang::C | Lang::Cpp => trimmed.starts_with("//") || trimmed.starts_with("/*"),
        Lang::Ruby => trimmed.starts_with('#'),
        Lang::Other => false,
    }
}

fn is_balanced_rust_attribute(lines: &[&str], start_idx: usize, end_idx: usize) -> bool {
    let first = lines[start_idx].trim();
    if !first.starts_with("#[") && !first.starts_with("#![") && !first.starts_with("#[!") {
        return false;
    }
    let mut depth: i32 = 0;
    for (line_offset, line) in lines[start_idx..=end_idx].iter().enumerate() {
        if line_offset > 0 && depth == 0 {
            return false;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let n = chars.len();
        while i < n {
            if i + 1 < n && chars[i] == '/' && chars[i + 1] == '/' {
                break;
            }
            if chars[i] == '"' {
                i += 1;
                while i < n && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < n {
                    i += 1;
                }
                continue;
            }
            if chars[i] == '[' {
                depth += 1;
            } else if chars[i] == ']' {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            i += 1;
        }
    }
    depth == 0
}

fn is_balanced_decorator(lines: &[&str], start_idx: usize, end_idx: usize) -> bool {
    let first = lines[start_idx].trim();
    if !first.starts_with('@') {
        return false;
    }
    let mut depth: i32 = 0;
    for (line_offset, line) in lines[start_idx..=end_idx].iter().enumerate() {
        if line_offset > 0 && depth == 0 {
            return false;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let n = chars.len();
        while i < n {
            if chars[i] == '#' {
                break;
            }
            if i + 1 < n && chars[i] == '/' && chars[i + 1] == '/' {
                break;
            }
            if chars[i] == '"' || chars[i] == '\'' {
                let quote = chars[i];
                i += 1;
                while i < n && chars[i] != quote {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < n {
                    i += 1;
                }
                continue;
            }
            if chars[i] == '(' || chars[i] == '[' || chars[i] == '{' {
                depth += 1;
            } else if chars[i] == ')' || chars[i] == ']' || chars[i] == '}' {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            i += 1;
        }
    }
    depth == 0
}

fn is_balanced_csharp_attribute(lines: &[&str], start_idx: usize, end_idx: usize) -> bool {
    let first = lines[start_idx].trim();
    if !first.starts_with('[') {
        return false;
    }
    let mut depth: i32 = 0;
    for (line_offset, line) in lines[start_idx..=end_idx].iter().enumerate() {
        if line_offset > 0 && depth == 0 {
            return false;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let n = chars.len();
        while i < n {
            if i + 1 < n && chars[i] == '/' && chars[i + 1] == '/' {
                break;
            }
            if chars[i] == '"' {
                i += 1;
                while i < n && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < n {
                    i += 1;
                }
                continue;
            }
            if chars[i] == '[' {
                depth += 1;
            } else if chars[i] == ']' {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            i += 1;
        }
    }
    depth == 0
}

fn find_nearest_symbol_names(
    symbols: &[crate::symbols::Symbol],
    target: &str,
    limit: usize,
) -> Vec<String> {
    let mut names: Vec<String> = symbols.iter().map(|s| s.name.clone()).collect();
    names.sort();
    names.dedup();

    names.sort_by_key(|n| (levenshtein(n, target), n.len()));
    names.truncate(limit);
    names
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut dp = vec![vec![0; b_chars.len() + 1]; a_chars.len() + 1];
    for (i, row) in dp.iter_mut().enumerate().take(a_chars.len() + 1) {
        row[0] = i;
    }
    for (j, val) in dp[0].iter_mut().enumerate().take(b_chars.len() + 1) {
        *val = j;
    }
    for i in 1..=a_chars.len() {
        for j in 1..=b_chars.len() {
            let cost = if a_chars[i - 1] == b_chars[j - 1] {
                0
            } else {
                1
            };
            dp[i][j] = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
        }
    }
    dp[a_chars.len()][b_chars.len()]
}

struct LineIndex {
    line_starts: Vec<usize>,
    line_ends: Vec<usize>, // including newline
    lines: Vec<String>,
    is_crlf: bool,
    ends_with_newline: bool,
    total_lines: u32,
}

impl LineIndex {
    fn line_start_byte(&self, line: u32) -> usize {
        if line == 0 || self.line_starts.is_empty() {
            0
        } else {
            let idx = (line - 1) as usize;
            if idx < self.line_starts.len() {
                self.line_starts[idx]
            } else {
                *self.line_starts.last().unwrap_or(&0)
            }
        }
    }

    fn line_end_byte(&self, line: u32) -> usize {
        if line == 0 || self.line_ends.is_empty() {
            0
        } else {
            let idx = (line - 1) as usize;
            if idx < self.line_ends.len() {
                self.line_ends[idx]
            } else {
                *self.line_ends.last().unwrap_or(&0)
            }
        }
    }

    fn line_at_byte(&self, byte_offset: usize) -> u32 {
        let mut line = 1;
        for (i, &start) in self.line_starts.iter().enumerate() {
            if start <= byte_offset {
                line = (i + 1) as u32;
            } else {
                break;
            }
        }
        line
    }

    fn get_line(&self, line: u32) -> &str {
        if line == 0 {
            ""
        } else {
            let idx = (line - 1) as usize;
            self.lines.get(idx).map(|s| s.as_str()).unwrap_or("")
        }
    }

    fn has_trailing_newline_at(&self, line: u32) -> bool {
        let idx = (line - 1) as usize;
        if idx < self.line_ends.len() && idx < self.line_starts.len() {
            self.line_ends[idx] > self.line_starts[idx]
        } else {
            false
        }
    }

    fn count_lines_in_span(&self, start_byte: usize, end_byte: usize) -> u32 {
        let mut count = 0;
        for &s in &self.line_starts {
            if s >= start_byte && s < end_byte {
                count += 1;
            }
        }
        count.max(1)
    }
}

fn index_lines(content: &str) -> LineIndex {
    let is_crlf = content.contains("\r\n");
    let ends_with_newline = content.ends_with('\n');

    let mut line_starts = Vec::new();
    let mut line_ends = Vec::new();
    let mut lines = Vec::new();

    let bytes = content.as_bytes();
    let mut cur_start = 0;
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let end = i + 1;
            line_starts.push(cur_start);
            line_ends.push(end);
            let line_slice = &bytes[cur_start..if i > cur_start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            }];
            lines.push(String::from_utf8_lossy(line_slice).to_string());
            cur_start = end;
        }
        i += 1;
    }

    if cur_start < bytes.len() {
        line_starts.push(cur_start);
        line_ends.push(bytes.len());
        lines.push(String::from_utf8_lossy(&bytes[cur_start..]).to_string());
    }

    let total_lines = lines.len() as u32;

    LineIndex {
        line_starts,
        line_ends,
        lines,
        is_crlf,
        ends_with_newline,
        total_lines,
    }
}

type AstRanges = (Option<(usize, usize)>, Option<(usize, usize)>);

fn find_ast_ranges(content: &str, lang: Lang, symbol: &crate::symbols::Symbol) -> AstRanges {
    let language = match crate::get_language(lang) {
        Some(l) => l,
        None => return (None, None),
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return (None, None);
    }

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return (None, None),
    };

    let bytes = content.as_bytes();
    let root = tree.root_node();

    // Find node matching symbol definition
    let symbol_node = find_matching_node(root, symbol, bytes);

    let symbol_range = symbol_node.map(|n| (n.start_byte(), n.end_byte()));
    let body_range = symbol_node
        .and_then(|n| find_body_child(n, lang))
        .map(|b| (b.start_byte(), b.end_byte()));

    (symbol_range, body_range)
}

fn find_matching_node<'a>(
    node: Node<'a>,
    symbol: &crate::symbols::Symbol,
    bytes: &[u8],
) -> Option<Node<'a>> {
    let row_start = node.start_position().row as u32 + 1;
    let row_end = node.end_position().row as u32 + 1;

    // Check if node matches symbol line range and name
    if (row_start == symbol.line_start || row_start == symbol.line_start - 1)
        && (row_end == symbol.line_end || row_end == symbol.line_end + 1)
        && node_matches_name(node, &symbol.name, bytes)
    {
        return Some(node);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(matched) = find_matching_node(child, symbol, bytes) {
            return Some(matched);
        }
    }

    None
}

fn node_matches_name(node: Node, name: &str, bytes: &[u8]) -> bool {
    if let Some(n) = node.child_by_field_name("name") {
        if n.utf8_text(bytes).unwrap_or("") == name {
            return true;
        }
    }
    // Check direct identifier child
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if (child.kind() == "identifier"
            || child.kind() == "type_identifier"
            || child.kind() == "name")
            && child.utf8_text(bytes).unwrap_or("") == name
        {
            return true;
        }
    }
    false
}

fn find_body_child<'a>(node: Node<'a>, lang: Lang) -> Option<Node<'a>> {
    if let Some(b) = node.child_by_field_name("body") {
        return Some(b);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let ck = child.kind();
        match lang {
            Lang::Rust if ck == "block" => return Some(child),
            Lang::CSharp if ck == "block" || ck == "arrow_expression_clause" => return Some(child),
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript if ck == "statement_block" => {
                return Some(child)
            }
            Lang::Python if ck == "block" => return Some(child),
            Lang::Go if ck == "block" => return Some(child),
            _ if crate::extra_body_kinds(lang).contains(&ck) => return Some(child),
            _ => {}
        }
    }
    None
}

fn reindent_content(raw: &str, target_indent: &str, nl: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.is_empty() {
        return String::new();
    }

    // Determine common leading whitespace among non-empty lines
    let mut min_leading = usize::MAX;
    for line in &lines {
        if !line.trim().is_empty() {
            let leading = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            if leading < min_leading {
                min_leading = leading;
            }
        }
    }
    if min_leading == usize::MAX {
        min_leading = 0;
    }

    let mut out = Vec::with_capacity(lines.len());
    for line in &lines {
        if line.trim().is_empty() {
            out.push(String::new());
        } else {
            let stripped = if line.len() >= min_leading {
                &line[min_leading..]
            } else {
                line.trim_start()
            };
            out.push(format!("{}{}", target_indent, stripped));
        }
    }

    out.join(nl)
}

fn detect_indent_unit(
    line_info: &LineIndex,
    symbol: &crate::symbols::Symbol,
    body_node_range: Option<(usize, usize)>,
    lang: Lang,
) -> String {
    let sym_line = line_info.get_line(symbol.line_start);
    let sym_indent = sym_line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect::<String>();

    if let Some((body_start, body_end)) = body_node_range {
        let start_line = line_info.line_at_byte(body_start);
        let end_line = line_info.line_at_byte(body_end);
        for l in start_line..=end_line {
            let line_text = line_info.get_line(l);
            if !line_text.trim().is_empty() {
                let line_indent = line_text
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect::<String>();
                if line_indent.starts_with(&sym_indent) && line_indent.len() > sym_indent.len() {
                    let diff = &line_indent[sym_indent.len()..];
                    if !diff.is_empty() {
                        return diff.to_string();
                    }
                }
            }
        }
    }

    // Fall back to the first indented line in the file
    for l in 1..=line_info.total_lines {
        let line_text = line_info.get_line(l);
        if !line_text.trim().is_empty() {
            let indent = line_text
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect::<String>();
            if !indent.is_empty() {
                if indent.starts_with('\t') {
                    return "\t".to_string();
                }
                return indent;
            }
        }
    }

    // Fall back to tab for Go and 4 spaces otherwise
    if lang == Lang::Go {
        "\t".to_string()
    } else {
        "    ".to_string()
    }
}

fn format_body_replacement(
    raw: &str,
    target_indent: &str,
    unit: &str,
    lang: Lang,
    nl: &str,
) -> String {
    let trimmed = raw.trim();

    if lang == Lang::Python || lang == Lang::Ruby {
        let body_indent = format!("{}{}", target_indent, unit);
        return reindent_content(raw, &body_indent, nl);
    }

    // Brace languages: Rust, C#, Go, TS, etc.
    let starts_brace = trimmed.starts_with('{');
    let ends_brace = trimmed.ends_with('}');

    let inner_content = if starts_brace && ends_brace {
        let without_outer = &trimmed[1..trimmed.len() - 1];
        without_outer.trim()
    } else {
        trimmed
    };

    if inner_content.is_empty() {
        format!("{{{nl}{target_indent}}}")
    } else {
        let inner_indent = format!("{}{}", target_indent, unit);
        let inner_lines = reindent_content(inner_content, &inner_indent, nl);
        format!("{{{nl}{}{nl}{target_indent}}}", inner_lines)
    }
}

pub fn generate_unified_diff(path: &str, original: &str, patched: &str) -> String {
    let orig_lines: Vec<&str> = original.lines().collect();
    let patch_lines: Vec<&str> = patched.lines().collect();

    // Find first differing line
    let mut first_diff = 0;
    while first_diff < orig_lines.len()
        && first_diff < patch_lines.len()
        && orig_lines[first_diff] == patch_lines[first_diff]
    {
        first_diff += 1;
    }

    // Find common suffix
    let mut suffix_orig = orig_lines.len();
    let mut suffix_patch = patch_lines.len();
    while suffix_orig > first_diff
        && suffix_patch > first_diff
        && orig_lines[suffix_orig - 1] == patch_lines[suffix_patch - 1]
    {
        suffix_orig -= 1;
        suffix_patch -= 1;
    }

    let ctx = 3;
    let orig_start = first_diff.saturating_sub(ctx);
    let orig_end = (suffix_orig + ctx).min(orig_lines.len());
    let patch_start = first_diff.saturating_sub(ctx);
    let patch_end = (suffix_patch + ctx).min(patch_lines.len());

    let orig_len = orig_end - orig_start;
    let patch_len = patch_end - patch_start;

    let mut out = String::new();
    out.push_str(&format!("--- a/{path}\n"));
    out.push_str(&format!("+++ b/{path}\n"));
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        orig_start + 1,
        orig_len,
        patch_start + 1,
        patch_len
    ));

    // Leading context
    for line in &orig_lines[orig_start..first_diff] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    // Removed lines
    for line in &orig_lines[first_diff..suffix_orig] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }

    // Added lines
    for line in &patch_lines[first_diff..suffix_patch] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }

    // Trailing context
    for line in &orig_lines[suffix_orig..orig_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}
