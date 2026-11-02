//! `extract-fn`: live-variable dataflow analysis and function extraction.

use super::*;

// =========================================================================
// DATAFLOW ANALYSIS & MULTI-LANGUAGE FUNCTION EXTRACTION
// =========================================================================

#[derive(Debug, Clone)]
struct VarDeclaration {
    #[allow(dead_code)]
    name: String,
    type_name: String,
    byte_offset: usize,
}

/// Perform live-variable dataflow analysis on parent function AST node
#[allow(clippy::type_complexity)]
fn analyze_dataflow(
    parent_node: Node,
    bytes: &[u8],
    start_byte: usize,
    end_byte: usize,
    lang: Lang,
) -> (
    Vec<ExtractedParam>,
    Vec<String>,
    HashMap<String, VarDeclaration>,
    HashMap<String, VarDeclaration>,
) {
    let mut defs_before: HashMap<String, VarDeclaration> = HashMap::new();
    let mut defs_inside: HashMap<String, VarDeclaration> = HashMap::new();
    let mut reads_inside: HashSet<String> = HashSet::new();
    let mut mutations_inside: HashSet<String> = HashSet::new();
    let mut reads_after: HashSet<String> = HashSet::new();

    // 1. Collect parent function parameters as Defs_before
    if let Some(params_node) = parent_node.child_by_field_name("parameters").or_else(|| {
        let mut walk = parent_node.walk();
        let res = parent_node.children(&mut walk).find(|&c| {
            c.kind() == "parameters"
                || c.kind() == "parameter_list"
                || c.kind() == "formal_parameters"
        });
        res
    }) {
        let mut walk = params_node.walk();
        for child in params_node.named_children(&mut walk) {
            let k = child.kind();
            if k == "self_parameter" {
                continue;
            }
            let name_node = child
                .child_by_field_name("name")
                .or_else(|| child.child_by_field_name("pattern"))
                .or_else(|| if k == "identifier" { Some(child) } else { None });

            if let Some(n) = name_node {
                let name = n.utf8_text(bytes).unwrap_or("").to_string();
                if name.is_empty() || name == "self" || name == "cls" {
                    continue;
                }
                let type_name = child
                    .child_by_field_name("type")
                    .map(|t| {
                        t.utf8_text(bytes)
                            .unwrap_or("usize")
                            .trim_start_matches(':')
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_else(|| match lang {
                        Lang::Rust => "usize".to_string(),
                        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => "any".to_string(),
                        Lang::Python => "".to_string(),
                        _ => "usize".to_string(),
                    });

                defs_before.insert(
                    name.clone(),
                    VarDeclaration {
                        name,
                        type_name,
                        byte_offset: child.start_byte(),
                    },
                );
            }
        }
    }

    // 2. Walk parent body to collect Defs, Reads, and Mutations
    walk_ast_dataflow(
        parent_node,
        bytes,
        start_byte,
        end_byte,
        &mut defs_before,
        &mut defs_inside,
        &mut reads_inside,
        &mut mutations_inside,
        &mut reads_after,
        lang,
    );

    // Params = (Reads_inside U Mutated_inside) INTERSECT Defs_before
    let mut params = Vec::new();
    for (name, decl) in &defs_before {
        if reads_inside.contains(name) || mutations_inside.contains(name) {
            let is_mut = mutations_inside.contains(name);
            let is_ref = is_mut && reads_after.contains(name);
            params.push(ExtractedParam {
                name: name.clone(),
                type_name: decl.type_name.clone(),
                is_mut,
                is_ref,
            });
        }
    }
    // Sort parameters deterministically by original declaration byte offset
    params.sort_by_key(|p| defs_before.get(&p.name).map(|d| d.byte_offset).unwrap_or(0));

    // Returns = (Defs_inside U Mutated_inside) INTERSECT Reads_after
    let mut return_names = Vec::new();
    for name in &reads_after {
        if defs_inside.contains_key(name)
            || (mutations_inside.contains(name) && defs_before.contains_key(name))
        {
            return_names.push(name.clone());
        }
    }
    return_names.sort();

    (params, return_names, defs_before, defs_inside)
}

#[allow(clippy::too_many_arguments)]
fn walk_ast_dataflow(
    node: Node,
    bytes: &[u8],
    start_byte: usize,
    end_byte: usize,
    defs_before: &mut HashMap<String, VarDeclaration>,
    defs_inside: &mut HashMap<String, VarDeclaration>,
    reads_inside: &mut HashSet<String>,
    mutations_inside: &mut HashSet<String>,
    reads_after: &mut HashSet<String>,
    lang: Lang,
) {
    let offset = node.start_byte();
    let kind = node.kind();

    // Check for declarations: let_declaration (Rust), variable_declarator (TS), assignment (Python)
    if kind == "let_declaration" || kind == "variable_declarator" {
        if let Some(pattern) = node
            .child_by_field_name("pattern")
            .or_else(|| node.child_by_field_name("name"))
        {
            let name = pattern.utf8_text(bytes).unwrap_or("").to_string();
            if !name.is_empty() {
                let type_name = node
                    .child_by_field_name("type")
                    .map(|t| {
                        t.utf8_text(bytes)
                            .unwrap_or("usize")
                            .trim_start_matches(':')
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_else(|| match lang {
                        Lang::Rust => "usize".to_string(),
                        Lang::TypeScript | Lang::JavaScript => "any".to_string(),
                        _ => "usize".to_string(),
                    });

                let decl = VarDeclaration {
                    name: name.clone(),
                    type_name,
                    byte_offset: offset,
                };

                if offset < start_byte {
                    defs_before.insert(name, decl);
                } else if offset >= start_byte && offset <= end_byte {
                    defs_inside.insert(name, decl);
                }
            }
        }
    } else if kind == "assignment" && lang == Lang::Python {
        if let Some(left) = node.child_by_field_name("left") {
            let name = left.utf8_text(bytes).unwrap_or("").to_string();
            if !name.is_empty() {
                let decl = VarDeclaration {
                    name: name.clone(),
                    type_name: String::new(),
                    byte_offset: offset,
                };
                if offset < start_byte {
                    defs_before.insert(name, decl);
                } else if offset >= start_byte && offset <= end_byte {
                    defs_inside.insert(name, decl);
                }
            }
        }
    }

    // Check for mutations: assignments or compound assignments
    if kind == "assignment_expression"
        || kind == "compound_assignment_expr"
        || kind == "augmented_assignment"
    {
        if let Some(left) = node.child_by_field_name("left") {
            let name = left.utf8_text(bytes).unwrap_or("");
            if offset >= start_byte && offset <= end_byte {
                mutations_inside.insert(name.to_string());
            }
        }
    }

    // Check for reads: identifier in expression context
    if kind == "identifier" {
        let name = node.utf8_text(bytes).unwrap_or("");
        // Filter out declaration names and field identifiers
        let parent_kind = node.parent().map(|p| p.kind()).unwrap_or("");
        let is_non_read = (parent_kind == "field_expression"
            && node.parent().unwrap().child_by_field_name("field") == Some(node))
            || (parent_kind == "attribute"
                && node.parent().unwrap().child_by_field_name("attribute") == Some(node))
            || (parent_kind == "let_declaration"
                && node.parent().unwrap().child_by_field_name("pattern") == Some(node))
            || (parent_kind == "variable_declarator"
                && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || (parent_kind == "function_item"
                && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || (parent_kind == "function_definition"
                && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || name == "self"
            || name == "cls";

        if !is_non_read && !name.is_empty() {
            if offset >= start_byte && offset <= end_byte {
                reads_inside.insert(name.to_string());
            } else if offset > end_byte {
                reads_after.insert(name.to_string());
            }
        }
    }

    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        walk_ast_dataflow(
            child,
            bytes,
            start_byte,
            end_byte,
            defs_before,
            defs_inside,
            reads_inside,
            mutations_inside,
            reads_after,
            lang,
        );
    }
}

/// Automated live-variable function extraction.
pub fn extract_function(
    _root: &Path,
    file_path: &Path,
    range: Range<usize>,
    name: &str,
) -> Result<ExtractResult> {
    let content = fs::read_to_string(file_path)?;
    let lang = Lang::from_path(file_path);
    let language = get_language(lang).ok_or_else(|| anyhow!("Unsupported language"))?;

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("{:?}", e))?;
    let tree = parser
        .parse(&content, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;

    let root = tree.root_node();
    let bytes = content.as_bytes();

    // Exact CRLF-safe byte indexing
    let mut line_starts = vec![0];
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let total_lines = if content.is_empty() {
        0
    } else {
        line_starts.len()
    };
    if range.start == 0 || range.end > total_lines || range.start > range.end {
        bail!(
            "Invalid line range {}..={} for file with {} lines",
            range.start,
            range.end,
            total_lines
        );
    }

    let start_byte = line_starts[range.start - 1];
    let end_byte = if range.end < line_starts.len() {
        line_starts[range.end]
    } else {
        content.len()
    };

    let parent_fn = find_function_at_line(root, range.start).ok_or_else(|| {
        anyhow!(
            "No enclosing function found for range {}..{}",
            range.start,
            range.end
        )
    })?;

    // Perform real live-variable dataflow analysis
    let (params, return_vars, defs_before, defs_inside) =
        analyze_dataflow(parent_fn, bytes, start_byte, end_byte, lang);
    let extracted_slice = &content[start_byte..end_byte];

    let is_async = extracted_slice.contains("await");
    let is_result = match lang {
        Lang::Rust => extracted_slice.contains('?') || extracted_slice.contains("Result"),
        _ => false,
    };

    // Synthesize language-idiomatic signature, body, and call site
    let (new_fn, call_site) = match lang {
        Lang::Rust => {
            let param_decls: Vec<String> = params
                .iter()
                .map(|p| {
                    if p.is_ref {
                        format!("{}: &mut {}", p.name, p.type_name)
                    } else if p.is_mut {
                        format!("mut {}: {}", p.name, p.type_name)
                    } else {
                        format!("{}: {}", p.name, p.type_name)
                    }
                })
                .collect();

            let ret_type = if return_vars.is_empty() {
                if is_result {
                    "Result<()>".to_string()
                } else {
                    String::new()
                }
            } else if return_vars.len() == 1 {
                let r_name = &return_vars[0];
                let ty = defs_inside
                    .get(r_name)
                    .or_else(|| defs_before.get(r_name))
                    .map(|d| d.type_name.as_str())
                    .unwrap_or("usize");
                if is_result {
                    format!("Result<{}>", ty)
                } else {
                    ty.to_string()
                }
            } else {
                let tuple_types = return_vars
                    .iter()
                    .map(|v| {
                        defs_inside
                            .get(v)
                            .or_else(|| defs_before.get(v))
                            .map(|d| d.type_name.as_str())
                            .unwrap_or("usize")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                if is_result {
                    format!("Result<({})>", tuple_types)
                } else {
                    format!("({})", tuple_types)
                }
            };

            let sig = format!(
                "{}fn {}({}){}",
                if is_async { "async " } else { "" },
                name,
                param_decls.join(", "),
                if ret_type.is_empty() {
                    String::new()
                } else {
                    format!(" -> {}", ret_type)
                }
            );

            let body_return = if return_vars.is_empty() {
                if is_result {
                    "\n    Ok(())".to_string()
                } else {
                    String::new()
                }
            } else if return_vars.len() == 1 {
                if is_result {
                    format!("\n    Ok({})", return_vars[0])
                } else {
                    format!("\n    {}", return_vars[0])
                }
            } else if is_result {
                format!("\n    Ok(({}))", return_vars.join(", "))
            } else {
                format!("\n    ({})", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{} {{\n    {}{}\n}}\n",
                sig,
                extracted_slice.trim(),
                body_return
            );

            let args: Vec<String> = params
                .iter()
                .map(|p| {
                    if p.is_ref {
                        format!("&mut {}", p.name)
                    } else {
                        p.name.clone()
                    }
                })
                .collect();

            let call_expr = format!(
                "{}({}){}{}",
                name,
                args.join(", "),
                if is_async { ".await" } else { "" },
                if is_result { "?" } else { "" }
            );

            let call_stmt = if return_vars.is_empty() {
                format!("{};", call_expr)
            } else if return_vars.len() == 1 {
                format!("let {} = {};", return_vars[0], call_expr)
            } else {
                format!("let ({}) = {};", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        Lang::Python => {
            let param_names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let sig = format!(
                "{}def {}({}):",
                if is_async { "async " } else { "" },
                name,
                param_names.join(", ")
            );

            let body_return = if return_vars.is_empty() {
                String::new()
            } else {
                format!("\n    return {}", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{}\n    {}{}\n",
                sig,
                extracted_slice.trim().replace('\n', "\n    "),
                body_return
            );

            let args = param_names.join(", ");
            let call_expr = format!("{}{}({})", if is_async { "await " } else { "" }, name, args);
            let call_stmt = if return_vars.is_empty() {
                call_expr
            } else {
                format!("{} = {}", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => {
            let param_decls: Vec<String> = params
                .iter()
                .map(|p| {
                    let ty = p.type_name.trim_start_matches(':').trim();
                    format!("{}: {}", p.name, if ty.is_empty() { "any" } else { ty })
                })
                .collect();

            let sig = format!(
                "{}function {}({})",
                if is_async { "async " } else { "" },
                name,
                param_decls.join(", ")
            );

            let body_return = if return_vars.is_empty() {
                String::new()
            } else if return_vars.len() == 1 {
                format!("\n    return {};", return_vars[0])
            } else {
                format!("\n    return [{}];", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{} {{\n    {}{}\n}}\n",
                sig,
                extracted_slice.trim(),
                body_return
            );

            let args: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let call_expr = format!(
                "{}{}({})",
                if is_async { "await " } else { "" },
                name,
                args.join(", ")
            );
            let call_stmt = if return_vars.is_empty() {
                format!("{};", call_expr)
            } else if return_vars.len() == 1 {
                format!("const {} = {};", return_vars[0], call_expr)
            } else {
                format!("const [{}] = {};", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        _ => bail!("Language {:?} not supported for function extraction", lang),
    };

    // Preserve original indentation for the call site
    let indent = content[line_starts[range.start - 1]..start_byte]
        .chars()
        .take_while(|c| c.is_whitespace() && *c != '\n' && *c != '\r')
        .collect::<String>();

    let indented_call_site = format!("{}{}\n", indent, call_site.trim());
    let parent_end_byte = parent_fn.end_byte();

    let edits = vec![
        TextEdit {
            start_byte: parent_end_byte,
            end_byte: parent_end_byte,
            replacement: new_fn.clone(),
        },
        TextEdit {
            start_byte,
            end_byte,
            replacement: indented_call_site.clone(),
        },
    ];

    let patched = apply_edits(&content, edits)?;
    fs::write(file_path, patched)?;

    Ok(ExtractResult {
        success: true,
        file_path: file_path.to_path_buf(),
        extracted_function: new_fn,
        call_site: indented_call_site,
        parameters: params,
        return_types: return_vars,
        is_async,
        is_result,
        diff: String::new(),
    })
}
