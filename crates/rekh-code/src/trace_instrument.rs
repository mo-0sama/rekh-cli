//! AST-driven runtime probe injection for the ephemeral tracer.
//!
//! Every probe is a single call to a helper (`__rekh_trace`) that is appended to (or, for Go,
//! imported into) the instrumented file. The helper enforces the in-process event cap
//! (`REKH_TRACE_CAP`, default 250) and writes one JSON object per line to the file named by
//! `REKH_TRACE_FILE` (falling back to `SCOUT_TRACE_FILE`); when no file is configured it
//! writes `[REKH_TRACE] {json}` to stderr instead.
//!
//! Supported languages: Rust, Python, TypeScript/TSX/JavaScript, Go and C#.

use anyhow::{anyhow, Result};
use scout_core::Lang;
use tree_sitter::{Node, Parser};

/// Default in-process event cap, mirrored by `scout_shell::trace_runner::MAX_TRACE_EVENTS`.
pub const DEFAULT_TRACE_CAP: usize = 250;

/// Marker prefix used by the stderr fallback transport.
pub const TRACE_MARKER: &str = "[REKH_TRACE]";

#[derive(Debug, Clone)]
struct ProbeEdit {
    byte_offset: usize,
    text: String,
}

/// Injects probes into function entry, variable mutations, branch arms and loop bodies.
pub fn inject_ast_probes(source: &str, lang: Lang, fn_name: &str) -> Result<String> {
    if !supports(lang) {
        return Err(anyhow!("Unsupported language for tracing: {:?}", lang));
    }
    let language = crate::get_language(lang)
        .ok_or_else(|| anyhow!("Unsupported language for tracing: {:?}", lang))?;
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("{:?}", e))?;

    let tree = parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;
    let root = tree.root_node();
    let bytes = source.as_bytes();

    let fn_node = find_function_node(root, fn_name, bytes)
        .ok_or_else(|| anyhow!("Function '{}' not found in source AST", fn_name))?;

    let mut edits: Vec<ProbeEdit> = Vec::new();
    collect_function_probes(fn_node, bytes, lang, &mut edits);

    // Apply edits bottom-to-top; ties keep insertion order via the stable sort.
    edits.sort_by(|a, b| b.byte_offset.cmp(&a.byte_offset));
    let mut result = source.to_string();
    for edit in edits {
        if edit.byte_offset <= result.len() {
            result.insert_str(edit.byte_offset, &edit.text);
        }
    }

    Ok(add_helper(result, lang))
}

fn supports(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Rust
            | Lang::Python
            | Lang::TypeScript
            | Lang::Tsx
            | Lang::JavaScript
            | Lang::Go
            | Lang::CSharp
    )
}

fn is_brace_style(lang: Lang) -> bool {
    !matches!(lang, Lang::Python)
}

fn find_function_node<'a>(node: Node<'a>, name: &str, bytes: &[u8]) -> Option<Node<'a>> {
    let kind = node.kind();
    if kind.contains("function") || kind.contains("method") {
        if let Some(name_node) = node.child_by_field_name("name") {
            if name_node.utf8_text(bytes).unwrap_or("") == name {
                return Some(node);
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = find_function_node(child, name, bytes) {
            return Some(found);
        }
    }
    None
}

/// Offset just inside a block: after `{` for brace languages, start of first statement for Python.
fn block_inner_offset(block: Node, bytes: &[u8]) -> usize {
    if block.start_byte() < bytes.len() && bytes[block.start_byte()] == b'{' {
        block.start_byte() + 1
    } else {
        block.start_byte()
    }
}

/// Wraps a probe statement for insertion at `offset` inside `block`.
fn place_in_block(lang: Lang, block: Node, bytes: &[u8], stmt: &str) -> ProbeEdit {
    let offset = block_inner_offset(block, bytes);
    if is_brace_style(lang) {
        ProbeEdit {
            byte_offset: offset,
            text: format!("\n    {stmt}"),
        }
    } else {
        let indent = " ".repeat(block.start_position().column);
        ProbeEdit {
            byte_offset: offset,
            text: format!("{stmt}\n{indent}"),
        }
    }
}

fn collect_function_probes(fn_node: Node, bytes: &[u8], lang: Lang, edits: &mut Vec<ProbeEdit>) {
    if let Some(body) = fn_node.child_by_field_name("body") {
        // Expression-bodied members (C# `=>`) have no block to instrument.
        if is_brace_style(lang) && bytes.get(body.start_byte()) != Some(&b'{') {
            return;
        }
        let line = body.start_position().row as u32 + 1;
        edits.push(place_in_block(
            lang,
            body,
            bytes,
            &probe_call(lang, line, "entry", None, None),
        ));
        walk_body_for_probes(body, bytes, lang, edits);
    }
}

fn walk_body_for_probes(node: Node, bytes: &[u8], lang: Lang, edits: &mut Vec<ProbeEdit>) {
    let kind = node.kind();
    let line = node.start_position().row as u32 + 1;

    // Variable mutations: probe after the whole statement.
    let is_decl = matches!(
        kind,
        "let_declaration"
            | "variable_declaration"
            | "lexical_declaration"
            | "local_declaration_statement"
    );
    let is_assign = matches!(
        kind,
        "assignment_expression" | "assignment" | "assignment_statement" | "short_var_declaration"
    );
    if is_decl || is_assign {
        if let Some(var_name) = extract_variable_name(node, bytes) {
            let stmt_node = if is_assign {
                match node.parent() {
                    Some(p) if p.kind() == "expression_statement" => p,
                    _ => node,
                }
            } else {
                node
            };
            // Only splice after complete statements.
            let ends_stmt = !is_brace_style(lang)
                || bytes.get(stmt_node.end_byte().wrapping_sub(1)) == Some(&b';')
                || lang == Lang::Go;
            if ends_stmt && !is_for_header(node) {
                let probe = probe_call(lang, line, "mutation", Some(&var_name), None);
                if is_brace_style(lang) {
                    edits.push(ProbeEdit {
                        byte_offset: stmt_node.end_byte(),
                        text: format!("\n    {probe}"),
                    });
                } else {
                    let indent = " ".repeat(stmt_node.start_position().column);
                    edits.push(ProbeEdit {
                        byte_offset: stmt_node.end_byte(),
                        text: format!("\n{indent}{probe}"),
                    });
                }
            }
        }
    }

    // Branch arms.
    if matches!(kind, "if_expression" | "if_statement") {
        if let Some(conseq) = node.child_by_field_name("consequence") {
            if is_block(lang, conseq, bytes) {
                let c_line = conseq.start_position().row as u32 + 1;
                edits.push(place_in_block(
                    lang,
                    conseq,
                    bytes,
                    &probe_call(lang, c_line, "branch", None, Some("then")),
                ));
            }
        }
        if let Some(alt) = node.child_by_field_name("alternative") {
            // Rust: else_clause { block }, Python: else_clause { body }, C-like: statement.
            let target = if is_block(lang, alt, bytes) {
                alt
            } else {
                alt.child_by_field_name("body")
                    .or_else(|| {
                        let mut c = alt.walk();
                        let found = alt.children(&mut c).find(|n| n.kind().ends_with("block"));
                        found
                    })
                    .unwrap_or(alt)
            };
            if is_block(lang, target, bytes) {
                let a_line = target.start_position().row as u32 + 1;
                edits.push(place_in_block(
                    lang,
                    target,
                    bytes,
                    &probe_call(lang, a_line, "branch", None, Some("else")),
                ));
            }
        }
    }

    // Loop bodies (+ iteration counter declared before the loop).
    if matches!(
        kind,
        "for_expression"
            | "while_expression"
            | "loop_expression"
            | "for_statement"
            | "while_statement"
            | "foreach_statement"
            | "for_in_statement"
            | "for_of_statement"
    ) {
        if let Some(body) = node.child_by_field_name("body") {
            if is_block(lang, body, bytes) {
                let l_line = body.start_position().row as u32 + 1;
                let decl = loop_counter_decl(lang, l_line);
                if is_brace_style(lang) {
                    edits.push(ProbeEdit {
                        byte_offset: node.start_byte(),
                        text: format!("{decl}\n    "),
                    });
                } else {
                    let indent = " ".repeat(node.start_position().column);
                    edits.push(ProbeEdit {
                        byte_offset: node.start_byte(),
                        text: format!("{decl}\n{indent}"),
                    });
                }
                edits.push(place_in_block(lang, body, bytes, &loop_probe(lang, l_line)));
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_body_for_probes(child, bytes, lang, edits);
    }
}

fn is_for_header(node: Node) -> bool {
    node.parent()
        .is_some_and(|p| matches!(p.kind(), "for_statement" | "for_clause"))
}

fn is_block(lang: Lang, node: Node, bytes: &[u8]) -> bool {
    if is_brace_style(lang) {
        bytes.get(node.start_byte()) == Some(&b'{')
    } else {
        node.kind() == "block"
    }
}

fn extract_variable_name(node: Node, bytes: &[u8]) -> Option<String> {
    let text_of = |n: Node| n.utf8_text(bytes).ok().map(|s| s.trim().to_string());
    let name = if let Some(p) = node.child_by_field_name("pattern") {
        text_of(p)
    } else if let Some(l) = node.child_by_field_name("left") {
        text_of(l)
    } else {
        // C#: local_declaration_statement > variable_declaration > variable_declarator(name)
        // JS/TS: lexical_declaration/variable_declaration > variable_declarator(name)
        let mut found = None;
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if n.kind() == "variable_declarator" {
                found = n
                    .child_by_field_name("name")
                    .or_else(|| n.child(0))
                    .and_then(text_of);
                break;
            }
            let mut c = n.walk();
            let kids: Vec<_> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        found
    }?;
    // Only simple identifiers are safe to print.
    let ident = name.trim_start_matches("mut ").trim();
    (!ident.is_empty() && ident.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| ident.to_string())
}

// ---------------------------------------------------------------------------
// Probe code generation
// ---------------------------------------------------------------------------

fn probe_call(lang: Lang, line: u32, kind: &str, var: Option<&str>, lit: Option<&str>) -> String {
    // Value expression: literal string for branches, formatted variable for mutations.
    let (var_arg, val_arg) = match (lang, var, lit) {
        (Lang::Rust, Some(v), _) => (
            format!("Some(\"{v}\")"),
            format!("Some(format!(\"{{:?}}\", {v}))"),
        ),
        (Lang::Rust, None, Some(s)) => ("None".into(), format!("Some(\"{s}\".to_string())")),
        (Lang::Rust, None, None) => ("None".into(), "None".into()),
        (Lang::Python, Some(v), _) => (format!("\"{v}\""), format!("repr({v})")),
        (Lang::Python, None, Some(s)) => ("None".into(), format!("\"{s}\"")),
        (Lang::Python, None, None) => ("None".into(), "None".into()),
        (Lang::Go, Some(v), _) => (format!("\"{v}\""), format!("__rekh_fmt.Sprint({v})")),
        (Lang::Go, None, Some(s)) => ("\"\"".into(), format!("\"{s}\"")),
        (Lang::Go, None, None) => ("\"\"".into(), "\"\"".into()),
        (Lang::CSharp, Some(v), _) => (format!("\"{v}\""), format!("System.Convert.ToString({v})")),
        (Lang::CSharp, None, Some(s)) => ("null".into(), format!("\"{s}\"")),
        (Lang::CSharp, None, None) => ("null".into(), "null".into()),
        (_, Some(v), _) => (format!("\"{v}\""), v.to_string()),
        (_, None, Some(s)) => ("null".into(), format!("\"{s}\"")),
        (_, None, None) => ("null".into(), "null".into()),
    };
    let iter_arg = match lang {
        Lang::Rust => "None",
        Lang::Python => "None",
        Lang::Go => "-1",
        Lang::CSharp => "-1",
        _ => "null",
    };
    match lang {
        Lang::Rust => {
            format!("__rekh_trace({line}, \"{kind}\", {var_arg}, {val_arg}, {iter_arg});")
        }
        Lang::Python => {
            format!("__rekh_trace({line}, \"{kind}\", {var_arg}, {val_arg}, {iter_arg})")
        }
        Lang::Go => format!("__rekh_trace({line}, \"{kind}\", {var_arg}, {val_arg}, {iter_arg})"),
        Lang::CSharp => {
            format!("__RekhTrace.Emit({line}, \"{kind}\", {var_arg}, {val_arg}, {iter_arg});")
        }
        _ => format!("__rekh_trace({line}, \"{kind}\", {var_arg}, {val_arg}, {iter_arg});"),
    }
}

fn loop_counter_decl(lang: Lang, line: u32) -> String {
    match lang {
        Lang::Rust => format!("let mut __rekh_iter_{line}: u32 = 0;"),
        Lang::Python => format!("__rekh_iter_{line} = 0"),
        Lang::Go => format!("var __rekh_iter_{line} int = 0"),
        Lang::CSharp => format!("int __rekh_iter_{line} = 0;"),
        _ => format!("let __rekh_iter_{line} = 0;"),
    }
}

/// Counts iterations; emits the first five and every 50th to protect the event cap.
fn loop_probe(lang: Lang, line: u32) -> String {
    let n = format!("__rekh_iter_{line}");
    match lang {
        Lang::Rust => format!(
            "{n} += 1; if {n} < 5 || ({n} % 50 == 0) {{ __rekh_trace({line}, \"loop\", None, Some(\"iter\".to_string()), Some({n})); }}"
        ),
        Lang::Python => format!(
            "{n} += 1; ({n} < 5 or {n} % 50 == 0) and __rekh_trace({line}, \"loop\", None, \"iter\", {n})"
        ),
        Lang::Go => format!(
            "{n}++; if {n} < 5 || ({n} % 50 == 0) {{ __rekh_trace({line}, \"loop\", \"\", \"iter\", {n}) }}"
        ),
        Lang::CSharp => format!(
            "{n}++; if ({n} < 5 || ({n} % 50 == 0)) {{ __RekhTrace.Emit({line}, \"loop\", null, \"iter\", {n}); }}"
        ),
        _ => format!(
            "{n}++; if ({n} < 5 || ({n} % 50 === 0)) {{ __rekh_trace({line}, \"loop\", null, \"iter\", {n}); }}"
        ),
    }
}

// ---------------------------------------------------------------------------
// Helper definitions
// ---------------------------------------------------------------------------

fn add_helper(mut src: String, lang: Lang) -> String {
    match lang {
        Lang::Go => {
            // Aliased imports cannot clash with imports already present in the file.
            let imports = "\nimport (\n\t__rekh_fmt \"fmt\"\n\t__rekh_os \"os\"\n\t__rekh_atomic \"sync/atomic\"\n\t__rekh_strconv \"strconv\"\n)\n";
            if let Some(pos) = src.find("package ") {
                let eol = src[pos..].find('\n').map(|i| pos + i).unwrap_or(src.len());
                src.insert_str(eol, imports);
            }
            src.push_str(GO_HELPER);
        }
        Lang::Rust => src.push_str(RUST_HELPER),
        Lang::Python => src.push_str(PY_HELPER),
        Lang::CSharp => src.push_str(CS_HELPER),
        Lang::TypeScript | Lang::Tsx => src.push_str(TS_HELPER),
        _ => src.push_str(JS_HELPER),
    }
    src
}

const RUST_HELPER: &str = r#"

#[allow(dead_code)]
fn __rekh_trace(line: u32, kind: &str, variable: Option<&str>, value: Option<String>, iteration: Option<u32>) {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let cap: usize = std::env::var("REKH_TRACE_CAP").ok().and_then(|v| v.parse().ok()).unwrap_or(250);
    if N.fetch_add(1, Ordering::SeqCst) >= cap {
        return;
    }
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    let q = |s: Option<String>| s.map(|x| format!("\"{}\"", esc(&x))).unwrap_or_else(|| "null".to_string());
    let json = format!(
        "{{\"line\": {}, \"kind\": \"{}\", \"variable\": {}, \"value\": {}, \"iteration\": {}}}",
        line, kind, q(variable.map(str::to_string)), q(value),
        iteration.map(|i| i.to_string()).unwrap_or_else(|| "null".to_string())
    );
    match std::env::var("REKH_TRACE_FILE").or_else(|_| std::env::var("SCOUT_TRACE_FILE")) {
        Ok(p) => {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{}", json);
            }
        }
        Err(_) => eprintln!("[REKH_TRACE] {}", json),
    }
}
"#;

const PY_HELPER: &str = r#"

def __rekh_trace(line, kind, variable, value, iteration):
    import os, sys, json
    g = globals()
    n = g.get("__rekh_n", 0)
    cap = int(os.environ.get("REKH_TRACE_CAP", "250"))
    g["__rekh_n"] = n + 1
    if n >= cap:
        return
    rec = json.dumps({"line": line, "kind": kind, "variable": variable,
                      "value": None if value is None else str(value), "iteration": iteration})
    path = os.environ.get("REKH_TRACE_FILE") or os.environ.get("SCOUT_TRACE_FILE")
    if path:
        with open(path, "a") as f:
            f.write(rec + "\n")
    else:
        sys.stderr.write("[REKH_TRACE] " + rec + "\n")
"#;

const JS_HELPER: &str = r#"

function __rekh_trace(line, kind, variable, value, iteration) {
  var g = globalThis;
  var env = (g.process && g.process.env) ? g.process.env : {};
  var n = g.__rekh_n || 0;
  var cap = parseInt(env.REKH_TRACE_CAP || '250', 10);
  g.__rekh_n = n + 1;
  if (n >= cap) { return; }
  var v = null;
  if (value !== null && value !== undefined) {
    if (typeof value === 'string') { v = value; } else { try { v = JSON.stringify(value); } catch (e) { v = String(value); } }
  }
  var rec = JSON.stringify({ line: line, kind: kind, variable: variable, value: v, iteration: iteration });
  var path = env.REKH_TRACE_FILE || env.SCOUT_TRACE_FILE;
  var req = g.require || (g.process && g.process.mainModule ? g.process.mainModule.require : undefined);
  if (path && req) { req('fs').appendFileSync(path, rec + '\n'); }
  else { g.console.error('[REKH_TRACE] ' + rec); }
}
"#;

const TS_HELPER: &str = r#"

function __rekh_trace(line: number, kind: string, variable: string | null, value: any, iteration: number | null): void {
  const g: any = globalThis;
  const env: any = (g.process && g.process.env) ? g.process.env : {};
  const n: number = g.__rekh_n || 0;
  const cap: number = parseInt(env.REKH_TRACE_CAP || '250', 10);
  g.__rekh_n = n + 1;
  if (n >= cap) { return; }
  let v: string | null = null;
  if (value !== null && value !== undefined) {
    if (typeof value === 'string') { v = value; } else { try { v = JSON.stringify(value); } catch (e) { v = String(value); } }
  }
  const rec: string = JSON.stringify({ line, kind, variable, value: v, iteration });
  const path: string | undefined = env.REKH_TRACE_FILE || env.SCOUT_TRACE_FILE;
  const req: any = g.require || (g.process && g.process.mainModule ? g.process.mainModule.require : undefined);
  if (path && req) { req('fs').appendFileSync(path, rec + '\n'); }
  else { g.console.error('[REKH_TRACE] ' + rec); }
}
"#;

const CS_HELPER: &str = r#"

internal static class __RekhTrace
{
    private static int _n;
    private static readonly object _gate = new object();
    public static void Emit(int line, string kind, string variable, string value, int iteration)
    {
        int cap = 250;
        int.TryParse(System.Environment.GetEnvironmentVariable("REKH_TRACE_CAP"), out cap);
        if (cap <= 0) cap = 250;
        if (System.Threading.Interlocked.Increment(ref _n) > cap) return;
        string Q(string s) => s == null ? "null" : "\"" + s.Replace("\\", "\\\\").Replace("\"", "\\\"").Replace("\n", "\\n").Replace("\r", "") + "\"";
        string rec = "{\"line\": " + line + ", \"kind\": \"" + kind + "\", \"variable\": " + Q(variable) + ", \"value\": " + Q(value) + ", \"iteration\": " + (iteration < 0 ? "null" : iteration.ToString()) + "}";
        string path = System.Environment.GetEnvironmentVariable("REKH_TRACE_FILE") ?? System.Environment.GetEnvironmentVariable("SCOUT_TRACE_FILE");
        if (!string.IsNullOrEmpty(path))
        {
            lock (_gate) { System.IO.File.AppendAllText(path, rec + "\n"); }
        }
        else
        {
            System.Console.Error.WriteLine("[REKH_TRACE] " + rec);
        }
    }
}
"#;

const GO_HELPER: &str = r#"

var __rekh_n int64

func __rekh_trace(line int, kind string, variable string, value string, iteration int) {
	cap := int64(250)
	if c, err := __rekh_strconv.Atoi(__rekh_os.Getenv("REKH_TRACE_CAP")); err == nil && c > 0 {
		cap = int64(c)
	}
	if __rekh_atomic.AddInt64(&__rekh_n, 1) > cap {
		return
	}
	q := func(s string) string { return __rekh_strconv.Quote(s) }
	varJSON, iterJSON := "null", "null"
	if variable != "" {
		varJSON = q(variable)
	}
	if iteration >= 0 {
		iterJSON = __rekh_strconv.Itoa(iteration)
	}
	rec := __rekh_fmt.Sprintf("{\"line\": %d, \"kind\": %s, \"variable\": %s, \"value\": %s, \"iteration\": %s}", line, q(kind), varJSON, q(value), iterJSON)
	path := __rekh_os.Getenv("REKH_TRACE_FILE")
	if path == "" {
		path = __rekh_os.Getenv("SCOUT_TRACE_FILE")
	}
	if path != "" {
		if f, err := __rekh_os.OpenFile(path, __rekh_os.O_APPEND|__rekh_os.O_CREATE|__rekh_os.O_WRONLY, 0o644); err == nil {
			f.WriteString(rec + "\n")
			f.Close()
		}
		return
	}
	__rekh_os.Stderr.WriteString("[REKH_TRACE] " + rec + "\n")
}
"#;
