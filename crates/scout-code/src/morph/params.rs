//! Parameter add/remove codemods with call-site propagation.

use super::*;

/// Cross-workspace parameter addition to function declaration and all call sites.
pub fn add_parameter(
    conn: &Connection,
    root: &Path,
    symbol: &str,
    decl: &str,
    call_arg: &str,
    pos: ParamPosition,
) -> Result<MorphResult> {
    let clean_symbol = symbol.split("::").last().unwrap_or(symbol);
    let mut file_edits: HashMap<PathBuf, Vec<TextEdit>> = HashMap::new();

    // 1. Locate function definition(s) in symbols table
    let mut stmt = conn.prepare(
        "SELECT path, line_start, line_end, name, kind, signature 
         FROM symbols 
         WHERE name = ?1 OR signature LIKE ?2",
    )?;
    let pattern = format!("%{}%", clean_symbol);
    let sym_rows: Vec<(String, u32, u32, String)> = stmt
        .query_map(rusqlite::params![clean_symbol, pattern], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(4)?))
        })?
        .flatten()
        .collect();

    if sym_rows.is_empty() {
        bail!("Symbol '{}' not found in symbols index", symbol);
    }

    let mut def_count = 0;
    for (rel_path, line_start, _line_end, kind) in &sym_rows {
        if !kind.contains("function") && !kind.contains("method") {
            continue;
        }
        let full_path = root.join(rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);

        if let Some(edit) =
            compute_declaration_param_edit(&content, lang, *line_start as usize, decl, pos)?
        {
            file_edits.entry(full_path).or_default().push(edit);
            def_count += 1;
        }
    }

    // 2. Locate all call sites in refs table
    let mut ref_stmt = conn.prepare("SELECT path, line FROM refs WHERE name = ?1")?;
    let ref_rows: Vec<(String, u32)> = ref_stmt
        .query_map([clean_symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();

    let mut call_count = 0;
    for (rel_path, line_num) in ref_rows {
        let full_path = root.join(&rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);

        let edits = compute_callsite_arg_edits(
            &content,
            lang,
            clean_symbol,
            line_num as usize,
            call_arg,
            pos,
        )?;
        for edit in edits {
            file_edits.entry(full_path.clone()).or_default().push(edit);
            call_count += 1;
        }
    }

    // 3. Apply edits with reverse byte-offset sorting and Tree-sitter validation
    let mut modified = Vec::new();
    let mut total_edits = 0;

    for (path, edits) in file_edits {
        let original = fs::read_to_string(&path)?;
        let updated = apply_edits(&original, edits)?;

        // Validate syntax with Tree-sitter
        let lang = Lang::from_path(&path);
        if let Some(language) = get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&language).is_ok() {
                if let Some(tree) = parser.parse(&updated, None) {
                    if tree.root_node().has_error() {
                        bail!(
                            "Syntax error introduced in '{}' after morph edit",
                            path.display()
                        );
                    }
                }
            }
        }

        fs::write(&path, updated)?;
        modified.push(path);
        total_edits += 1;
    }

    Ok(MorphResult {
        success: true,
        modified_files: modified,
        edits_count: total_edits,
        message: format!(
            "Successfully updated {} definitions and {} call sites across workspace",
            def_count, call_count
        ),
        diff: None,
    })
}

/// Compute parameter insertion edit on a declaration AST node.
fn compute_declaration_param_edit(
    content: &str,
    lang: Lang,
    target_line: usize,
    decl: &str,
    pos: ParamPosition,
) -> Result<Option<TextEdit>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(None),
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("{:?}", e))?;
    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow!("Failed to parse source"))?;

    let root = tree.root_node();

    let func_node = match find_function_at_line(root, target_line) {
        Some(n) => n,
        None => return Ok(None),
    };

    let params_node = func_node.child_by_field_name("parameters").or_else(|| {
        func_node.children(&mut func_node.walk()).find(|c| {
            c.kind() == "parameters"
                || c.kind() == "parameter_list"
                || c.kind() == "formal_parameters"
        })
    });

    let Some(params) = params_node else {
        return Ok(None);
    };

    let start_byte = params.start_byte();
    let end_byte = params.end_byte();
    let param_text = &content[start_byte..end_byte];

    let edit = match pos {
        ParamPosition::Last => {
            let closing_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
            let inside = param_text[1..closing_paren_idx].trim();
            if inside.is_empty() {
                TextEdit {
                    start_byte: start_byte + 1,
                    end_byte: start_byte + 1,
                    replacement: decl.to_string(),
                }
            } else if inside.ends_with(',') {
                TextEdit {
                    start_byte: start_byte + closing_paren_idx,
                    end_byte: start_byte + closing_paren_idx,
                    replacement: format!(" {} ", decl),
                }
            } else {
                TextEdit {
                    start_byte: start_byte + closing_paren_idx,
                    end_byte: start_byte + closing_paren_idx,
                    replacement: format!(", {}", decl),
                }
            }
        }
        ParamPosition::First => {
            let mut walk = params.walk();
            let mut has_receiver = false;
            let mut receiver_node = None;
            if let Some(child) = params.named_children(&mut walk).next() {
                let k = child.kind();
                let text = child.utf8_text(content.as_bytes()).unwrap_or("");
                if k == "self_parameter"
                    || text == "self"
                    || text == "&self"
                    || text == "&mut self"
                    || text == "mut self"
                {
                    has_receiver = true;
                    receiver_node = Some(child);
                }
            }

            if has_receiver {
                let rec = receiver_node.unwrap();
                let rec_end = rec.end_byte();
                let remaining = &content[rec_end..end_byte];
                if let Some(comma_offset) = remaining.find(',') {
                    let insert_pos = rec_end + comma_offset + 1;
                    TextEdit {
                        start_byte: insert_pos,
                        end_byte: insert_pos,
                        replacement: format!(" {} ", decl),
                    }
                } else {
                    TextEdit {
                        start_byte: rec_end,
                        end_byte: rec_end,
                        replacement: format!(", {}", decl),
                    }
                }
            } else {
                let open_paren_idx = param_text.find('(').unwrap_or(0);
                let close_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
                let inside = param_text[open_paren_idx + 1..close_paren_idx].trim();
                if inside.is_empty() {
                    TextEdit {
                        start_byte: start_byte + open_paren_idx + 1,
                        end_byte: start_byte + open_paren_idx + 1,
                        replacement: decl.to_string(),
                    }
                } else {
                    TextEdit {
                        start_byte: start_byte + open_paren_idx + 1,
                        end_byte: start_byte + open_paren_idx + 1,
                        replacement: format!("{}, ", decl),
                    }
                }
            }
        }
        ParamPosition::Index(_) => {
            let closing_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
            TextEdit {
                start_byte: start_byte + closing_paren_idx,
                end_byte: start_byte + closing_paren_idx,
                replacement: format!(", {}", decl),
            }
        }
    };

    Ok(Some(edit))
}

/// Compute argument insertion edit on call sites.
fn compute_callsite_arg_edits(
    content: &str,
    lang: Lang,
    func_name: &str,
    target_line: usize,
    call_arg: &str,
    _pos: ParamPosition,
) -> Result<Vec<TextEdit>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(Vec::new()),
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("{:?}", e))?;
    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(Vec::new()),
    };

    let bytes = content.as_bytes();
    let mut edits = Vec::new();

    find_calls_at_line(
        tree.root_node(),
        func_name,
        target_line,
        bytes,
        &mut edits,
        call_arg,
    );
    Ok(edits)
}

fn find_calls_at_line(
    node: Node,
    func_name: &str,
    target_line: usize,
    bytes: &[u8],
    edits: &mut Vec<TextEdit>,
    call_arg: &str,
) {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    if target_line < start_line || target_line > end_line {
        return;
    }

    let kind = node.kind();
    if kind == "call_expression"
        || kind == "invocation_expression"
        || kind == "method_invocation"
        || kind == "call"
    {
        let is_match = node
            .child_by_field_name("function")
            .map(|f| {
                let text = f.utf8_text(bytes).unwrap_or("");
                text == func_name
                    || text.ends_with(&format!(".{}", func_name))
                    || text.ends_with(&format!("::{}", func_name))
            })
            .unwrap_or(false);

        if is_match {
            if let Some(args_node) = node.child_by_field_name("arguments").or_else(|| {
                node.children(&mut node.walk())
                    .find(|c| c.kind() == "arguments" || c.kind() == "argument_list")
            }) {
                let start_byte = args_node.start_byte();
                let end_byte = args_node.end_byte();
                let text = &std::str::from_utf8(bytes).unwrap_or("")[start_byte..end_byte];
                let closing_idx = text.rfind(')').unwrap_or(text.len());
                let inside = text[1..closing_idx].trim();

                let replacement = if inside.is_empty() {
                    call_arg.to_string()
                } else if inside.ends_with(',') {
                    format!(" {}", call_arg)
                } else {
                    format!(", {}", call_arg)
                };

                edits.push(TextEdit {
                    start_byte: start_byte + closing_idx,
                    end_byte: start_byte + closing_idx,
                    replacement,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_calls_at_line(child, func_name, target_line, bytes, edits, call_arg);
    }
}

/// Helper: compute precise byte range to delete an element from a comma-separated list
fn compute_item_deletion_range(item_node: Node, container: Node, content: &str) -> (usize, usize) {
    let mut named_items = Vec::new();
    let mut walk = container.walk();
    for child in container.named_children(&mut walk) {
        let k = child.kind();
        if k != "(" && k != ")" && k != "{" && k != "}" && k != "," {
            named_items.push(child);
        }
    }

    if named_items.len() <= 1 {
        return (item_node.start_byte(), item_node.end_byte());
    }

    let idx = named_items
        .iter()
        .position(|n| n.id() == item_node.id())
        .unwrap_or(0);

    if idx < named_items.len() - 1 {
        // Delete item and following comma/whitespace up to next item
        let next_start = named_items[idx + 1].start_byte();
        (item_node.start_byte(), next_start)
    } else {
        // Last item: delete preceding comma up to item end (and check for trailing comma)
        let bytes = content.as_bytes();
        let prev_end = if idx > 0 {
            named_items[idx - 1].end_byte()
        } else {
            container.start_byte() + 1
        };
        let mut comma_start = prev_end;
        if let Some(pos) = bytes[prev_end..item_node.start_byte()]
            .iter()
            .position(|&b| b == b',')
        {
            comma_start = prev_end + pos;
        }
        let mut item_end = item_node.end_byte();
        for (offset, &b) in bytes[item_node.end_byte()..container.end_byte()]
            .iter()
            .enumerate()
        {
            if b == b',' {
                item_end = item_node.end_byte() + offset + 1;
                break;
            } else if !b.is_ascii_whitespace() {
                break;
            }
        }
        (comma_start, item_end)
    }
}

/// Cross-workspace parameter removal from function declaration and caller invocations.
pub fn remove_parameter(
    conn: &Connection,
    root: &Path,
    symbol: &str,
    param_name: &str,
) -> Result<MorphResult> {
    let clean_symbol = symbol.split("::").last().unwrap_or(symbol);
    let mut file_edits: HashMap<PathBuf, Vec<TextEdit>> = HashMap::new();

    // 1. Locate function definition(s)
    let mut stmt = conn.prepare(
        "SELECT path, line_start, line_end, name, kind, signature 
         FROM symbols 
         WHERE name = ?1 OR signature LIKE ?2",
    )?;
    let pattern = format!("%{}%", clean_symbol);
    let sym_rows: Vec<(String, u32, u32, String)> = stmt
        .query_map(rusqlite::params![clean_symbol, pattern], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(4)?))
        })?
        .flatten()
        .collect();

    if sym_rows.is_empty() {
        bail!("Symbol '{}' not found in symbols index", symbol);
    }

    let mut def_count = 0;
    let mut target_param_index = None;
    let mut has_receiver_in_def = false;

    for (rel_path, line_start, _line_end, kind) in &sym_rows {
        if !kind.contains("function") && !kind.contains("method") {
            continue;
        }
        let full_path = root.join(rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);
        let language = match get_language(lang) {
            Some(l) => l,
            None => continue,
        };

        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|e| anyhow!("{:?}", e))?;
        let tree = parser
            .parse(&content, None)
            .ok_or_else(|| anyhow!("Failed to parse"))?;
        let root_node = tree.root_node();

        if let Some(func_node) = find_function_at_line(root_node, *line_start as usize) {
            if let Some(params_node) = func_node.child_by_field_name("parameters").or_else(|| {
                let mut walk = func_node.walk();
                let res = func_node.children(&mut walk).find(|&c| {
                    c.kind() == "parameters"
                        || c.kind() == "parameter_list"
                        || c.kind() == "formal_parameters"
                });
                res
            }) {
                let mut walk = params_node.walk();
                let mut idx = 0;
                for child in params_node.named_children(&mut walk) {
                    let k = child.kind();
                    let text = child.utf8_text(content.as_bytes()).unwrap_or("");
                    if k == "self_parameter"
                        || text == "self"
                        || text == "&self"
                        || text == "&mut self"
                    {
                        has_receiver_in_def = true;
                        continue;
                    }
                    let name_text = child
                        .child_by_field_name("name")
                        .or_else(|| child.child_by_field_name("pattern"))
                        .map(|n| n.utf8_text(content.as_bytes()).unwrap_or(""))
                        .unwrap_or_else(|| {
                            if k == "identifier" {
                                child.utf8_text(content.as_bytes()).unwrap_or("")
                            } else {
                                ""
                            }
                        });

                    if name_text == param_name {
                        let (start, end) =
                            compute_item_deletion_range(child, params_node, &content);
                        file_edits
                            .entry(full_path.clone())
                            .or_default()
                            .push(TextEdit {
                                start_byte: start,
                                end_byte: end,
                                replacement: String::new(),
                            });
                        target_param_index = Some(idx);
                        def_count += 1;
                        break;
                    }
                    idx += 1;
                }
            }
        }
    }

    let Some(param_idx) = target_param_index else {
        bail!(
            "Parameter '{}' not found in definition of '{}'",
            param_name,
            symbol
        );
    };

    // 2. Locate all call sites and remove corresponding argument
    let mut ref_stmt = conn.prepare("SELECT path, line FROM refs WHERE name = ?1")?;
    let ref_rows: Vec<(String, u32)> = ref_stmt
        .query_map([clean_symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();

    let mut call_count = 0;
    for (rel_path, line_num) in ref_rows {
        let full_path = root.join(&rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);
        let language = match get_language(lang) {
            Some(l) => l,
            None => continue,
        };

        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|e| anyhow!("{:?}", e))?;
        let tree = match parser.parse(&content, None) {
            Some(t) => t,
            None => continue,
        };

        let mut edits = Vec::new();
        find_and_delete_call_arg(
            tree.root_node(),
            &CallArgTarget {
                func_name: clean_symbol,
                target_line: line_num as usize,
                bytes: content.as_bytes(),
                content: &content,
                param_idx,
                has_receiver_in_def,
            },
            &mut edits,
        );

        for edit in edits {
            file_edits.entry(full_path.clone()).or_default().push(edit);
            call_count += 1;
        }
    }

    // 3. Apply edits with reverse byte-offset sorting and Tree-sitter validation
    let mut modified = Vec::new();
    let mut total_edits = 0;

    for (path, edits) in file_edits {
        let original = fs::read_to_string(&path)?;
        let updated = apply_edits(&original, edits)?;

        let lang = Lang::from_path(&path);
        if let Some(language) = get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&language).is_ok() {
                if let Some(tree) = parser.parse(&updated, None) {
                    if tree.root_node().has_error() {
                        bail!(
                            "Syntax error introduced in '{}' after remove_parameter edit",
                            path.display()
                        );
                    }
                }
            }
        }

        fs::write(&path, updated)?;
        modified.push(path);
        total_edits += 1;
    }

    Ok(MorphResult {
        success: true,
        modified_files: modified,
        edits_count: total_edits,
        message: format!(
            "Successfully removed parameter '{}' from {} definitions and {} call sites",
            param_name, def_count, call_count
        ),
        diff: None,
    })
}

/// Which call-site argument to delete, and the source it lives in.
struct CallArgTarget<'a> {
    func_name: &'a str,
    target_line: usize,
    bytes: &'a [u8],
    content: &'a str,
    param_idx: usize,
    has_receiver_in_def: bool,
}

fn find_and_delete_call_arg(node: Node, target: &CallArgTarget<'_>, edits: &mut Vec<TextEdit>) {
    let CallArgTarget {
        func_name,
        target_line,
        bytes,
        content,
        param_idx,
        has_receiver_in_def,
    } = *target;
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    if target_line < start_line || target_line > end_line {
        return;
    }

    let kind = node.kind();
    if kind == "call_expression"
        || kind == "invocation_expression"
        || kind == "method_invocation"
        || kind == "call"
    {
        let is_match = node
            .child_by_field_name("function")
            .map(|f| {
                let text = f.utf8_text(bytes).unwrap_or("");
                text == func_name
                    || text.ends_with(&format!(".{}", func_name))
                    || text.ends_with(&format!("::{}", func_name))
            })
            .unwrap_or(false);

        if is_match {
            if let Some(args_node) = node.child_by_field_name("arguments").or_else(|| {
                let mut walk = node.walk();
                let res = node
                    .children(&mut walk)
                    .find(|&c| c.kind() == "arguments" || c.kind() == "argument_list");
                res
            }) {
                let mut named_args = Vec::new();
                let mut walk = args_node.walk();
                for child in args_node.named_children(&mut walk) {
                    let k = child.kind();
                    if k != "(" && k != ")" && k != "," {
                        named_args.push(child);
                    }
                }

                // If function had receiver in definition, check if call site is method style or static
                let is_method_call = node
                    .child_by_field_name("function")
                    .map(|f| {
                        let k = f.kind();
                        k == "field_expression"
                            || k == "member_access_expression"
                            || f.utf8_text(bytes).unwrap_or("").contains('.')
                    })
                    .unwrap_or(false);

                let effective_idx =
                    if has_receiver_in_def && !is_method_call && named_args.len() > param_idx + 1 {
                        param_idx + 1
                    } else {
                        param_idx
                    };

                if effective_idx < named_args.len() {
                    let arg_node = named_args[effective_idx];
                    let (start, end) = compute_item_deletion_range(arg_node, args_node, content);
                    edits.push(TextEdit {
                        start_byte: start,
                        end_byte: end,
                        replacement: String::new(),
                    });
                }
            }
        }
    }

    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        find_and_delete_call_arg(child, target, edits);
    }
}
