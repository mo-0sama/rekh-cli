//! Branch-boundary value extractor ($K-1, K, K+1$) and golden assertion table test synthesizer.

use crate::get_language;
use anyhow::{anyhow, bail, Result};
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use tree_sitter::{Node, Parser};

/// Single boundary test case.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundaryCase {
    pub variable: String,
    pub boundary_values: Vec<String>,
}

/// Outcome of test synthesis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestGenResult {
    pub function_name: String,
    pub target_file: PathBuf,
    pub boundary_values: Vec<BoundaryCase>,
    pub test_code: String,
    pub golden_captured: bool,
    pub applied_to_disk: bool,
}

/// Extract branch boundary values and generate parameterized unit test.
pub fn generate_tests(
    target_spec: &str,
    capture_golden: bool,
    write_to_disk: bool,
) -> Result<TestGenResult> {
    let (file_path_str, fn_name) = if let Some((f, func)) = target_spec.split_once("::") {
        (f, func)
    } else {
        bail!("Target must be specified as 'path/to/file.rs::function_name'");
    };

    let path = PathBuf::from(file_path_str);
    if !path.exists() {
        bail!("Source file '{}' does not exist", path.display());
    }

    let content = fs::read_to_string(&path)?;
    let lang = Lang::from_path(&path);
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

    let func_node = find_function_by_name(root, fn_name, bytes)
        .ok_or_else(|| anyhow!("Function '{}' not found in '{}'", fn_name, path.display()))?;

    // 1. Mine AST branch comparisons for K-1, K, K+1
    let mut mined_literals = HashSet::new();
    mine_boundary_literals(func_node, bytes, &mut mined_literals);

    let mut boundary_cases = Vec::new();
    for (var, k) in &mined_literals {
        boundary_cases.push(BoundaryCase {
            variable: var.clone(),
            boundary_values: vec![
                format!("{}", k.saturating_sub(1)),
                format!("{}", k),
                format!("{}", k.saturating_add(1)),
            ],
        });
    }

    // 2. Synthesize test function code
    let test_fn_name = format!("test_{}_boundaries", fn_name);
    let mut test_body = format!("\n#[test]\nfn {}() {{\n", test_fn_name);

    let mut golden_captured_actual = false;

    if capture_golden {
        // Prefer real execution (exact for any pure function); fall back to static branch evaluation.
        let all_inputs: Vec<String> = boundary_cases
            .iter()
            .flat_map(|c| c.boundary_values.iter().cloned())
            .collect();
        let captured = if lang == Lang::Rust {
            capture_golden_via_runner(&path, fn_name, &all_inputs)
        } else {
            None
        }
        .or_else(|| evaluate_ast_pure_branch(func_node, bytes, &boundary_cases));
        if let Some(eval_cases) = captured {
            test_body.push_str("    let cases = vec![\n");
            for (input_val, expected_val) in eval_cases {
                test_body.push_str(&format!("        ({}, {}),\n", input_val, expected_val));
            }
            test_body.push_str("    ];\n\n    for (input, expected) in cases {\n");
            test_body.push_str(&format!(
                "        assert_eq!({}(input), expected);\n",
                fn_name
            ));
            test_body.push_str("    }\n}\n");
            golden_captured_actual = true;
        } else {
            test_body.push_str("    let cases = vec![\n");
            for case in &boundary_cases {
                for val in &case.boundary_values {
                    test_body.push_str(&format!(
                        "        ({}, /* expected for {} */),\n",
                        val, case.variable
                    ));
                }
            }
            test_body.push_str("    ];\n\n    for (input, expected) in cases {\n");
            test_body.push_str(&format!(
                "        assert_eq!({}(input), expected);\n",
                fn_name
            ));
            test_body.push_str("    }\n}\n");
            golden_captured_actual = false;
        }
    } else {
        test_body.push_str("    let cases = vec![\n");
        for case in &boundary_cases {
            for val in &case.boundary_values {
                test_body.push_str(&format!(
                    "        ({}, /* boundary for {} */),\n",
                    val, case.variable
                ));
            }
        }
        test_body.push_str("    ];\n\n    for (input, _) in cases {\n");
        test_body.push_str(&format!("        let _ = {}(input);\n", fn_name));
        test_body.push_str("    }\n}\n");
    }

    if write_to_disk {
        let mut updated = content.clone();
        if !updated.contains("#[cfg(test)]") {
            updated.push_str("\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n");
            updated.push_str(&test_body);
            updated.push_str("}\n");
        } else {
            let insert_idx = updated.rfind('}').unwrap_or(updated.len());
            updated.insert_str(insert_idx, &test_body);
        }
        fs::write(&path, updated)?;
    }

    Ok(TestGenResult {
        function_name: fn_name.to_string(),
        target_file: path,
        boundary_values: boundary_cases,
        test_code: test_body,
        golden_captured: golden_captured_actual,
        applied_to_disk: write_to_disk,
    })
}

/// Nearest ancestor directory containing a `Cargo.toml`.
fn find_cargo_root(path: &std::path::Path) -> Option<PathBuf> {
    let abs = path.canonicalize().ok()?;
    abs.ancestors()
        .skip(1)
        .find(|d| d.join("Cargo.toml").is_file())
        .map(|d| d.to_path_buf())
}

/// Executes `fn_name` on every input by temporarily appending a capture test to the file
/// and running it with `cargo test`, then restores the file byte-for-byte. Returns the
/// `(input, expected)` pairs using `{:?}` renderings (valid Rust literals for common types);
/// inputs that panic are skipped. `None` when not in a cargo package or the build fails.
fn capture_golden_via_runner(
    path: &std::path::Path,
    fn_name: &str,
    inputs: &[String],
) -> Option<Vec<(String, String)>> {
    if inputs.is_empty() {
        return None;
    }
    let crate_root = find_cargo_root(path)?;
    let guard = scout_store::snapshot::WorkspaceRollbackGuard::snapshot(std::slice::from_ref(
        &path.to_path_buf(),
    ))
    .ok()?;

    let original = fs::read_to_string(path).ok()?;
    let mut harness = String::from(
        "\n#[cfg(test)]\nmod __rekh_golden {\n    use super::*;\n    #[test]\n    fn __rekh_golden_capture() {\n",
    );
    for input in inputs {
        harness.push_str(&format!(
            "        match std::panic::catch_unwind(|| {fn_name}({input})) {{\n            Ok(v) => println!(\"REKH_GOLDEN\\t{input}\\t{{:?}}\", v),\n            Err(_) => println!(\"REKH_GOLDEN_PANIC\\t{input}\"),\n        }}\n"
        ));
    }
    harness.push_str("    }\n}\n");
    fs::write(path, format!("{original}{harness}")).ok()?;

    let mut child = std::process::Command::new("cargo")
        .args([
            "test",
            "--quiet",
            "__rekh_golden_capture",
            "--",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(&crate_root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let status = loop {
        match child.try_wait().ok()? {
            Some(st) => break st,
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    };
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        use std::io::Read;
        let _ = so.read_to_string(&mut out);
    }
    // Restore the source (guard also restores on drop; explicit write keeps it deterministic).
    let _ = fs::write(path, &original);
    drop(guard);
    if !status.success() {
        return None;
    }

    let mut results = Vec::new();
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("REKH_GOLDEN\t") {
            if let Some((input, value)) = rest.split_once('\t') {
                results.push((input.to_string(), value.to_string()));
            }
        }
    }
    (!results.is_empty()).then_some(results)
}

fn evaluate_ast_pure_branch(
    func_node: Node,
    bytes: &[u8],
    boundary_cases: &[BoundaryCase],
) -> Option<Vec<(String, String)>> {
    let if_expr = find_first_if(func_node)?;
    let condition = if_expr.child_by_field_name("condition")?;
    let consequence = if_expr.child_by_field_name("consequence")?;
    let alternative = if_expr.child_by_field_name("alternative")?;

    let left = condition
        .child_by_field_name("left")?
        .utf8_text(bytes)
        .ok()?;
    let op = condition
        .child_by_field_name("operator")?
        .utf8_text(bytes)
        .ok()?;
    let right = condition
        .child_by_field_name("right")?
        .utf8_text(bytes)
        .ok()?;

    let true_raw = consequence.utf8_text(bytes).ok()?;
    let true_val = true_raw
        .trim()
        .trim_matches(|c| c == '{' || c == '}' || c == ';')
        .trim();

    let false_raw = alternative.utf8_text(bytes).ok()?;
    let false_val = false_raw
        .trim()
        .trim_start_matches("else")
        .trim()
        .trim_matches(|c| c == '{' || c == '}' || c == ';')
        .trim();

    let mut results = Vec::new();
    for case in boundary_cases {
        for val_str in &case.boundary_values {
            if let Ok(v) = val_str.parse::<i64>() {
                let cond_res = if case.variable == left {
                    if let Ok(right_k) = right.parse::<i64>() {
                        match op {
                            ">=" => Some(v >= right_k),
                            ">" => Some(v > right_k),
                            "<=" => Some(v <= right_k),
                            "<" => Some(v < right_k),
                            "==" => Some(v == right_k),
                            "!=" => Some(v != right_k),
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else if case.variable == right {
                    if let Ok(left_k) = left.parse::<i64>() {
                        match op {
                            ">=" => Some(left_k >= v),
                            ">" => Some(left_k > v),
                            "<=" => Some(left_k <= v),
                            "<" => Some(left_k < v),
                            "==" => Some(left_k == v),
                            "!=" => Some(left_k != v),
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some(res) = cond_res {
                    let exp = if res { true_val } else { false_val };
                    results.push((val_str.clone(), exp.to_string()));
                }
            }
        }
    }

    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

fn find_first_if(node: Node) -> Option<Node> {
    if node.kind() == "if_expression" || node.kind() == "if_statement" {
        return Some(node);
    }
    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        if let Some(found) = find_first_if(child) {
            return Some(found);
        }
    }
    None
}

fn mine_boundary_literals(node: Node, bytes: &[u8], out: &mut HashSet<(String, i64)>) {
    if node.kind() == "binary_expression" {
        if let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) {
            let left_text = left.utf8_text(bytes).unwrap_or("");
            let right_text = right.utf8_text(bytes).unwrap_or("");

            if let Ok(k) = right_text.parse::<i64>() {
                out.insert((left_text.to_string(), k));
            } else if let Ok(k) = left_text.parse::<i64>() {
                out.insert((right_text.to_string(), k));
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        mine_boundary_literals(child, bytes, out);
    }
}

fn find_function_by_name<'a>(node: Node<'a>, name: &str, bytes: &[u8]) -> Option<Node<'a>> {
    let kind = node.kind();
    if kind.contains("function") || kind.contains("method") {
        if let Some(name_node) = crate::declared_name_node(node) {
            if name_node.utf8_text(bytes).unwrap_or("") == name {
                return Some(node);
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(n) = find_function_by_name(child, name, bytes) {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mine_literals_rust() {
        let source = "fn check(x: i32) -> bool { if x > 10 { true } else { false } }";
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        let mut mined = HashSet::new();
        mine_boundary_literals(tree.root_node(), source.as_bytes(), &mut mined);
        assert!(mined.contains(&("x".to_string(), 10)));
    }

    #[test]
    fn test_generate_tests_boundary_synthesis() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("check.rs");
        let source = r#"
pub fn check_threshold(val: i64) -> bool {
    if val >= 50 {
        true
    } else {
        false
    }
}
"#;
        std::fs::write(&file_path, source).unwrap();
        let target_spec = format!("{}::check_threshold", file_path.display());
        let res = generate_tests(&target_spec, false, false).unwrap();
        assert_eq!(res.function_name, "check_threshold");
        assert!(res
            .boundary_values
            .iter()
            .any(|b| b.boundary_values.contains(&"49".to_string())));
        assert!(res
            .boundary_values
            .iter()
            .any(|b| b.boundary_values.contains(&"50".to_string())));
        assert!(res.test_code.contains("test_check_threshold_boundaries"));
        assert!(res.test_code.contains("50"));
    }

    #[test]
    fn test_generate_tests_i64_max_no_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("overflow.rs");
        let source = r#"
pub fn check_timestamp(ts: i64) -> bool {
    if ts >= 9223372036854775807 {
        true
    } else {
        false
    }
}
"#;
        std::fs::write(&file_path, source).unwrap();
        let target_spec = format!("{}::check_timestamp", file_path.display());
        let res = generate_tests(&target_spec, false, false).unwrap();
        let b = &res.boundary_values[0];
        assert_eq!(
            b.boundary_values,
            vec![
                "9223372036854775806",
                "9223372036854775807",
                "9223372036854775807",
            ]
        );
    }

    #[test]
    fn test_generate_tests_golden_capture() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("golden.rs");
        let source = r#"
pub fn check_threshold(val: i64) -> bool {
    if val >= 50 {
        true
    } else {
        false
    }
}
"#;
        std::fs::write(&file_path, source).unwrap();
        let target_spec = format!("{}::check_threshold", file_path.display());
        let res = generate_tests(&target_spec, true, false).unwrap();
        assert!(res.golden_captured);
        assert!(res.test_code.contains("(49, false)"));
        assert!(res.test_code.contains("(50, true)"));
        assert!(res.test_code.contains("(51, true)"));
        assert!(res
            .test_code
            .contains("assert_eq!(check_threshold(input), expected)"));
    }

    #[test]
    fn test_golden_capture_via_cargo_runner_is_exact() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"gold\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        // Branch results are computed expressions, which static evaluation cannot resolve.
        let source = "pub fn score(val: i64) -> i64 {\n    if val >= 10 {\n        val * 2\n    } else {\n        val + 100\n    }\n}\n";
        let file = dir.path().join("src/lib.rs");
        std::fs::write(&file, source).unwrap();
        let spec = format!("{}::score", file.display());
        let res = generate_tests(&spec, true, false).unwrap();
        assert!(res.golden_captured);
        assert!(res.test_code.contains("(9, 109)"), "{}", res.test_code);
        assert!(res.test_code.contains("(10, 20)"), "{}", res.test_code);
        assert!(res.test_code.contains("(11, 22)"), "{}", res.test_code);
        // Source file restored.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    }
}
