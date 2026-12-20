use rekh_code::{extract_symbols, skeleton};
use rekh_core::Lang;
use rekh_store::Store;
use std::fs;

#[test]
fn test_golden_rust() {
    let path = "tests/fixtures/rust/sample.rs";
    let content = fs::read_to_string(path).unwrap();
    let analysis = extract_symbols("sample.rs", &content, Lang::Rust).unwrap();

    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Greeter"), "should contain Greeter struct");
    assert!(names.contains(&"new"), "should contain new method");
    assert!(names.contains(&"greet"), "should contain greet method");
    assert!(
        names.contains(&"standalone"),
        "should contain standalone function"
    );

    let skel = skeleton(&content, Lang::Rust);
    assert!(skel.contains("pub struct Greeter"));
    assert!(skel.contains("pub fn new(greeting: &str) -> Self { … }"));
    assert!(skel.contains("pub fn greet(&self, name: &str) -> String { … }"));
    assert!(skel.contains("pub fn standalone() { … }"));
    assert!(!skel.contains("format!"));
}

#[test]
fn test_golden_csharp() {
    let path = "tests/fixtures/csharp/sample.cs";
    let content = fs::read_to_string(path).unwrap();
    let analysis = extract_symbols("sample.cs", &content, Lang::CSharp).unwrap();

    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Greeter"));
    assert!(names.contains(&"Greet"));

    let skel = skeleton(&content, Lang::CSharp);
    assert!(skel.contains("public class Greeter"));
    assert!(
        skel.contains("public Greeter(string greeting){ … }")
            || skel.contains("public Greeter(string greeting)\n    { … }")
    );
    assert!(
        skel.contains("public string Greet(string name)\n    { … }")
            || skel.contains("public string Greet(string name){ … }")
    );
}

#[test]
fn test_golden_typescript() {
    let path = "tests/fixtures/typescript/sample.ts";
    let content = fs::read_to_string(path).unwrap();
    let analysis = extract_symbols("sample.ts", &content, Lang::TypeScript).unwrap();

    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Message"));
    assert!(names.contains(&"Greeter"));
    assert!(names.contains(&"greet"));

    let skel = skeleton(&content, Lang::TypeScript);
    assert!(skel.contains("export interface Message"));
    assert!(skel.contains("export class Greeter"));
    assert!(
        skel.contains("greet(name: string): string { … }")
            || skel.contains("greet(name: string): string{ … }")
    );
}

#[test]
fn test_golden_python() {
    let path = "tests/fixtures/python/sample.py";
    let content = fs::read_to_string(path).unwrap();
    let analysis = extract_symbols("sample.py", &content, Lang::Python).unwrap();

    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Greeter"));
    assert!(names.contains(&"greet"));

    let skel = skeleton(&content, Lang::Python);
    println!("PYTHON SKEL:\n{}", skel);
    assert!(skel.contains("class Greeter:"));
    assert!(skel.contains("def greet(self, name: str) -> str:"));
}

#[test]
fn test_golden_go() {
    let path = "tests/fixtures/go/sample.go";
    let content = fs::read_to_string(path).unwrap();
    let analysis = extract_symbols("sample.go", &content, Lang::Go).unwrap();

    let names: Vec<&str> = analysis.symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Greeter"));
    assert!(names.contains(&"Greet"));
    assert!(names.contains(&"New"));

    let skel = skeleton(&content, Lang::Go);
    assert!(skel.contains("type Greeter struct"));
    assert!(
        skel.contains("func (g *Greeter) Greet(name string) string { … }")
            || skel.contains("func (g *Greeter) Greet(name string) string{ … }")
    );
}

#[test]
fn test_skeleton_token_budget_on_native_supervisor_adapter() {
    let cwd = std::env::current_dir().unwrap();
    let root = rekh_core::find_root(&cwd);
    let adapter_path = root.join("src/AgentForge.Adapters/Providers/NativeSupervisorAdapter.cs");
    if !adapter_path.exists() {
        eprintln!("skipping: requires the AgentForge monorepo checkout");
        return;
    }

    let raw_content = fs::read_to_string(&adapter_path).unwrap();
    let raw_tokens = rekh_pack::tokens::count(&raw_content);

    let skel = skeleton(&raw_content, Lang::CSharp);
    let skel_tokens = rekh_pack::tokens::count(&skel);

    println!(
        "NativeSupervisorAdapter: raw={} tokens, skeleton={} tokens ({:.1}%)",
        raw_tokens,
        skel_tokens,
        (skel_tokens as f64 / raw_tokens as f64) * 100.0
    );

    // Acceptance criterion: A skeleton is at most 25% of the source's tokens
    assert!(
        skel_tokens as f64 <= (raw_tokens as f64) * 0.25,
        "Skeleton must be <= 25% of raw tokens, got {:.1}%",
        (skel_tokens as f64 / raw_tokens as f64) * 100.0
    );
}

#[test]
fn test_repo_map_acceptance() {
    let cwd = std::env::current_dir().unwrap();
    let root = rekh_core::find_root(&cwd);
    let db_path = rekh_core::paths::db_path(&root);
    if !db_path.exists() || !root.join("src/AgentForge.Adapters").exists() {
        return; // Only run when the AgentForge monorepo is checked out and indexed
    }

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let graph = rekh_code::RefGraph::build(&conn).unwrap();
    let started = std::time::Instant::now();
    // The test runs against the live monorepo, so global PageRank shifts whenever engine/ grows.
    // Keep headroom here instead of changing the production default budget.
    const ACCEPTANCE_BUDGET: usize = 2500;
    let map = rekh_code::build_repo_map(&conn, &graph, ACCEPTANCE_BUDGET, None).unwrap();
    let duration = started.elapsed();

    println!(
        "Map tokens: {}, files: {}, elapsed: {:?}",
        map.tokens, map.files_included, duration
    );

    let ranks = rekh_code::pagerank(&graph, None);
    let mut file_order: Vec<usize> = (0..graph.files.len()).collect();
    file_order.sort_by(|&a, &b| ranks[b].partial_cmp(&ranks[a]).unwrap());

    for (rank_idx, &file_idx) in file_order.iter().enumerate().take(66) {
        let path = &graph.files[file_idx];
        println!(
            "Rank #{}: {} (pagerank={})",
            rank_idx, path, ranks[file_idx]
        );
    }

    let targets = [
        "AdapterRegistry",
        "RouterService",
        "TaskWorkerExecutor",
        "NativeSupervisorAdapter",
        "ContextManager",
    ];

    for target in &targets {
        assert!(
            map.text.contains(target),
            "Repo map must contain target symbol/class '{}' at budget {}",
            target,
            ACCEPTANCE_BUDGET
        );
    }

    let max_ms = if cfg!(debug_assertions) { 600 } else { 300 };
    assert!(
        duration.as_millis()
            < max_ms
                * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                },
        "Repo map must build under {}ms, took {:?}",
        max_ms,
        duration
    );
}

#[test]
fn test_expand_file_range_and_symbol() {
    let cwd = std::env::current_dir().unwrap();
    let root = rekh_core::find_root(&cwd);
    let store = rekh_store::Store::open(&root).unwrap();

    // 1. Expand file range
    let expanded_range = rekh_code::expand_target(
        &root,
        &store,
        "crates/rekh-code/src/lib.rs:1-10",
        None,
        None,
    )
    .unwrap();
    assert_eq!(expanded_range.kind, "file_range");
    assert!(expanded_range.text.contains("Code intelligence for Rekh"));

    // 2. Expand symbol via sym:...
    if rekh_core::paths::db_path(&root).exists() && root.join("src/AgentForge.Application").exists()
    {
        let expanded_sym =
            rekh_code::expand_target(&root, &store, "sym:RouterService.ResolveRoute", None, None)
                .unwrap();
        assert_eq!(expanded_sym.kind, "method");
        assert!(expanded_sym.text.contains("ResolveRoute"));

        let expanded_class =
            rekh_code::expand_target(&root, &store, "sym:ContextManager", None, None).unwrap();
        assert!(expanded_class.text.contains("ContextManager"));
    }

    // 3. Expand blob handle
    let handle = store
        .put("output", "test_label", b"Hello from blob storage!")
        .unwrap();
    let expanded_blob = rekh_code::expand_target(&root, &store, &handle, None, None).unwrap();
    assert_eq!(expanded_blob.text.trim(), "Hello from blob storage!");
}

#[test]
fn test_elastic_fold_golden_scope_and_blob_handles() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let code = r#"// Header comment
pub struct ComplexPipeline {
    name: String,
}

impl ComplexPipeline {
    pub fn step_alpha(&self) -> usize {
        let x = 1;
        let y = 2;
        let z = x + y;
        z * 10
    }

    pub fn step_target(&self, input: usize) -> Result<usize, String> {
        let intermediate = input * 2;
        if intermediate > 50 {
            let error_line = intermediate + 1; // Line 18: target line
            return Ok(error_line);
        }
        Ok(intermediate)
    }

    pub fn step_omega(&self) -> bool {
        let mut ready = true;
        for _ in 0..10 {
            ready = !ready;
        }
        ready
    }
}
"#;

    let res = rekh_code::elastic_fold_with_store(
        code,
        rekh_core::Lang::Rust,
        17,
        19,
        Some(&store),
        Some("src/pipeline.rs"),
    )
    .unwrap();

    // 1. Output includes enclosing struct/impl and function signatures (never cut mid-scope)
    assert!(res.folded_text.contains("impl ComplexPipeline {"));
    assert!(res
        .folded_text
        .contains("pub fn step_target(&self, input: usize) -> Result<usize, String> {"));
    assert!(res
        .folded_text
        .contains("let error_line = intermediate + 1;"));
    assert!(res.folded_text.ends_with('}'));

    // 2. Unrelated siblings are folded and carry [expand: h:...]
    assert!(res.folded_text.contains("[expand: h:"));
    assert!(res.folded_lines_count < res.original_lines_count);

    // 3. Extract the expand handle and verify retrieving content from store
    let idx = res.folded_text.find("[expand: ").unwrap();
    let handle_part = &res.folded_text[idx + 9..];
    let end_idx = handle_part.find(']').unwrap();
    let handle = &handle_part[..end_idx];

    let expanded = rekh_code::expand_target(dir.path(), &store, handle, None, None).unwrap();
    assert!(
        expanded.text.contains("ComplexPipeline")
            || expanded.text.contains("step_alpha")
            || expanded.text.contains("step_omega"),
        "Blob behind handle must contain the folded sibling code: got {}",
        expanded.text
    );
}

#[test]
fn test_repo_map_contracts_annotations_and_budget_hold() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    let sample_code = r#"
pub struct DataProcessor;

impl DataProcessor {
    pub fn process_file(&self, path: &str) -> usize {
        assert!(!path.is_empty());
        let content = std::fs::read_to_string(path).unwrap();
        content.len()
    }
}
"#;
    std::fs::write(src_dir.join("processor.rs"), sample_code).unwrap();

    let store = Store::open(root).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["src/processor.rs", sample_code.len() as i64, 1i64, "dummy_hash", "rust", 1i64],
    ).unwrap();

    let _ = rekh_code::index_code(&store, root).unwrap();
    let graph = rekh_code::RefGraph::build(store.conn()).unwrap();

    // 1. Generate map with contracts enabled under budget 500
    let map = rekh_code::build_repo_map_with_contracts(
        store.conn(),
        &graph,
        500,
        None,
        None,
        true,
        Some(root),
    )
    .unwrap();

    println!("Map with contracts:\n{}", map.text);
    assert!(
        map.tokens <= 500,
        "Tokens {} must be <= budget 500",
        map.tokens
    );
    assert!(map.text.contains("DataProcessor"));
    assert!(map.text.contains("process_file"));
    // Verify contract annotation appears
    assert!(
        map.text.contains("// @guards:")
            && map.text.contains("@panics:")
            && map.text.contains("@io:"),
        "Map text must contain contract annotation: got {}",
        map.text
    );
    assert!(map.text.contains("assert!"));
    assert!(map.text.contains("unwrap"));
    assert!(map.text.contains("fs"));

    // 2. Tight budget test: budget 25 tokens - must still respect invariant
    let tight_map = rekh_code::build_repo_map_with_contracts(
        store.conn(),
        &graph,
        25,
        None,
        None,
        true,
        Some(root),
    )
    .unwrap();
    assert!(
        tight_map.tokens <= 25,
        "Tight tokens {} must be <= 25",
        tight_map.tokens
    );
}

#[test]
fn test_churn_weighted_pagerank_and_latency_bound() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. Initialize git repo
    let run_git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(status.status.success(), "git {:?} failed", args);
    };

    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);

    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    let old_file = src_dir.join("old_module.rs");
    let recent_file = src_dir.join("recent_module.rs");

    std::fs::write(
        &old_file,
        "pub struct OldModule;\nimpl OldModule { pub fn old_fn(&self) {} }\n",
    )
    .unwrap();
    std::fs::write(
        &recent_file,
        "pub struct RecentModule;\nimpl RecentModule { pub fn recent_fn(&self) {} }\n",
    )
    .unwrap();

    run_git(&["add", "."]);
    run_git(&["commit", "-m", "commit 1: initial"]);

    // Make 4 subsequent commits on recent_module.rs only to generate high git churn
    for i in 2..=5 {
        std::fs::write(&recent_file, format!("pub struct RecentModule;\nimpl RecentModule {{ pub fn recent_fn_{i}(&self) {{}} }}\n")).unwrap();
        run_git(&["add", "src/recent_module.rs"]);
        run_git(&["commit", "-m", &format!("commit {i}: update recent")]);
    }

    // 2. Index into store
    let store = Store::open(root).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["src/old_module.rs", 100i64, 1i64, "h1", "rust", 1i64],
    ).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["src/recent_module.rs", 100i64, 1i64, "h2", "rust", 1i64],
    ).unwrap();

    let _ = rekh_code::index_code(&store, root).unwrap();
    let graph = rekh_code::RefGraph::build(store.conn()).unwrap();

    // 3. Build repo map with churn weighting under budget 2000
    let start = std::time::Instant::now();
    let map = rekh_code::build_repo_map_with_contracts(
        store.conn(),
        &graph,
        2000,
        None,
        None,
        false,
        Some(root),
    )
    .unwrap();
    let elapsed = start.elapsed();
    println!("Churn repo map took: {:?}", elapsed);

    assert!(
        elapsed
            < std::time::Duration::from_millis(
                300 * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                }
            ),
        "Map generation must be < 300 ms, took {:?}",
        elapsed
    );

    // 4. Verify that recent_module.rs ranks higher than old_module.rs
    let pos_recent = map
        .text
        .find("src/recent_module.rs")
        .expect("recent_module must be in map");
    let pos_old = map
        .text
        .find("src/old_module.rs")
        .expect("old_module must be in map");
    assert!(
        pos_recent < pos_old,
        "Recent module (pos {}) must appear earlier in map than old module (pos {}) due to churn weighting",
        pos_recent,
        pos_old
    );

    // 5. Verify caching per HEAD: subsequent call is instantaneous
    let start_cached = std::time::Instant::now();
    let cached_map = rekh_code::build_repo_map_with_contracts(
        store.conn(),
        &graph,
        2000,
        None,
        None,
        false,
        Some(root),
    )
    .unwrap();
    let cached_elapsed = start_cached.elapsed();
    println!("Cached churn repo map took: {:?}", cached_elapsed);
    assert_eq!(map.text, cached_map.text);
    assert!(
        cached_elapsed
            < std::time::Duration::from_millis(
                50 * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                }
            ),
        "Cached map should take < 50 ms, took {:?}",
        cached_elapsed
    );
}

#[test]
fn test_parallel_edge_extraction_and_cold_index_timing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();

    let store = Store::open(root).unwrap();

    // Create 30 synthetic source files with functions, structs, and cross-references
    for i in 0..30 {
        let code = format!(
            r#"
pub struct Service{i} {{
    pub id: u64,
}}

impl Service{i} {{
    pub fn process_{i}(&self) -> u64 {{
        let base = self.id;
        let next = Service{next}::new();
        base + next.id
    }}

    pub fn helper_{i}(val: u64) -> bool {{
        val > {i}
    }}
}}
"#,
            i = i,
            next = (i + 1) % 30
        );

        let file_name = format!("src/service_{}.rs", i);
        std::fs::write(root.join(&file_name), &code).unwrap();

        store.conn().execute(
            "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![file_name, code.len() as i64, 1i64, format!("hash_{}", i), "rust", 1i64],
        ).unwrap();
    }

    let start = std::time::Instant::now();
    let count = rekh_code::index_code(&store, root).unwrap();
    let elapsed = start.elapsed();

    println!("Parallel edge extraction cold index took: {:?}", elapsed);
    assert!(
        count > 60,
        "Expected symbols from all 30 files, got {}",
        count
    );
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "Cold index must be < 2 seconds, took {:?}",
        elapsed
    );

    // Verify references table populated
    let ref_count: usize = store
        .conn()
        .query_row("SELECT count(*) FROM refs", [], |r| r.get(0))
        .unwrap();
    assert!(
        ref_count > 0,
        "References must be extracted across files in parallel"
    );
}

#[test]
fn test_run_impact_targeting_and_fallback_in_git_repo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let run_cmd = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
    };

    run_cmd(&["init"]);
    run_cmd(&["config", "user.name", "Tester"]);
    run_cmd(&["config", "user.email", "tester@example.com"]);

    let src = root.join("src");
    let tests = root.join("tests");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&tests).unwrap();

    let calc_code = r#"
pub fn calculate_sum(a: i32, b: i32) -> i32 {
    a + b
}

pub fn calculate_product(a: i32, b: i32) -> i32 {
    a * b
}
"#;
    std::fs::write(src.join("calculator.rs"), calc_code).unwrap();

    let test_sum_code = r#"
#[test]
fn test_sum() {
    let res = calculate_sum(2, 2);
    assert_eq!(res, 4);
}
"#;
    std::fs::write(tests.join("test_sum.rs"), test_sum_code).unwrap();

    let test_prod_code = r#"
#[test]
fn test_product() {
    let res = calculate_product(3, 3);
    assert_eq!(res, 9);
}
"#;
    std::fs::write(tests.join("test_product.rs"), test_prod_code).unwrap();

    let readme = "# My Project\n";
    std::fs::write(root.join("README.md"), readme).unwrap();

    run_cmd(&["add", "."]);
    run_cmd(&["commit", "-m", "initial commit"]);

    let store = Store::open(root).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["src/calculator.rs", calc_code.len() as i64, 1i64, "h1", "rust", 1i64],
    ).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["tests/test_sum.rs", test_sum_code.len() as i64, 1i64, "h2", "rust", 1i64],
    ).unwrap();
    store.conn().execute(
        "INSERT INTO files (path, size, mtime_ns, hash, lang, indexed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params!["tests/test_product.rs", test_prod_code.len() as i64, 1i64, "h3", "rust", 1i64],
    ).unwrap();

    rekh_code::index_code(&store, root).unwrap();

    // 1. Modifying src/calculator.rs:
    // git diff points to src/calculator.rs
    std::fs::write(
        src.join("calculator.rs"),
        format!("{}\n// modification", calc_code),
    )
    .unwrap();

    let diff_out = std::process::Command::new("git")
        .args(["diff", "--name-only", "HEAD"])
        .current_dir(root)
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&diff_out.stdout);
    let changed_files: Vec<&str> = stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(changed_files, vec!["src/calculator.rs"]);

    let mut affected_tests = std::collections::HashSet::new();
    for cf in &changed_files {
        if let Ok(rep) = rekh_code::analyze_impact(store.conn(), cf, 2, 0.1) {
            for t in rep.affected_tests {
                affected_tests.insert(t);
            }
        }
    }

    let mut test_vec: Vec<String> = affected_tests.into_iter().collect();
    test_vec.sort();
    assert!(test_vec.contains(&"tests/test_sum.rs".to_string()));
    assert!(test_vec.contains(&"tests/test_product.rs".to_string()));

    let cmd = rekh_code::build_impact_test_command("cargo test", &test_vec);
    assert!(cmd.contains("--test test_sum"));
    assert!(cmd.contains("--test test_product"));

    // 2. Fallback when changed file has no mapped tests (e.g. README.md modification)
    run_cmd(&["checkout", "--", "src/calculator.rs"]);
    std::fs::write(root.join("README.md"), "# Updated Docs\n").unwrap();

    let diff_out_docs = std::process::Command::new("git")
        .args(["diff", "--name-only", "HEAD"])
        .current_dir(root)
        .output()
        .unwrap();
    let stdout_docs = String::from_utf8_lossy(&diff_out_docs.stdout);
    let changed_docs: Vec<&str> = stdout_docs
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(changed_docs, vec!["README.md"]);

    let mut affected_docs_tests = Vec::new();
    for cf in &changed_docs {
        if let Ok(rep) = rekh_code::analyze_impact(store.conn(), cf, 2, 0.1) {
            affected_docs_tests.extend(rep.affected_tests);
        }
    }
    assert!(affected_docs_tests.is_empty());

    // When empty, fallback must return original unmodified command
    let fallback_cmd = rekh_code::build_impact_test_command("cargo test", &affected_docs_tests);
    assert_eq!(fallback_cmd, "cargo test");
}

#[test]
fn test_multiroot_workspace_subprojects_and_scoped_map() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. services/auth (Rust)
    let auth_dir = root.join("services/auth/src");
    std::fs::create_dir_all(&auth_dir).unwrap();
    std::fs::write(
        root.join("services/auth/Cargo.toml"),
        "[package]\nname = \"auth-service\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        auth_dir.join("lib.rs"),
        "pub struct AuthService;\nimpl AuthService {\n    pub fn login() {}\n}\n",
    )
    .unwrap();

    // 2. web (Node/TS)
    let web_dir = root.join("web/src");
    std::fs::create_dir_all(&web_dir).unwrap();
    std::fs::write(
        root.join("web/package.json"),
        r#"{"name": "frontend-web", "version": "1.0.0"}"#,
    )
    .unwrap();
    std::fs::write(
        web_dir.join("index.ts"),
        "export class WebPortal {\n    render(): void {}\n}\n",
    )
    .unwrap();

    // 3. api (C#)
    let api_dir = root.join("src/AgentForge.Api");
    std::fs::create_dir_all(&api_dir).unwrap();
    std::fs::write(
        api_dir.join("AgentForge.Api.csproj"),
        "<Project Sdk=\"Microsoft.NET.Sdk.Web\"></Project>",
    )
    .unwrap();
    std::fs::write(
        api_dir.join("Controllers.cs"),
        "public class ApiServer {\n    public void Start() {}\n}\n",
    )
    .unwrap();

    // Index all projects in the single workspace store
    let idx = rekh_index::Index::open(root).unwrap();
    idx.refresh().unwrap();

    let store = rekh_store::Store::open(root).unwrap();
    rekh_code::index_code(&store, root).unwrap();

    // Test sub-project discovery
    let subprojects = rekh_code::detect_subprojects(root);
    assert_eq!(subprojects.len(), 3);
    let names: Vec<&str> = subprojects.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"auth-service"));
    assert!(names.contains(&"frontend-web"));
    assert!(names.contains(&"AgentForge.Api"));

    let graph = rekh_code::RefGraph::build(store.conn()).unwrap();

    // Test map scoped to auth-service
    let map_auth = rekh_code::build_repo_map_scoped(
        store.conn(),
        &graph,
        2000,
        &rekh_code::MapOptions {
            focus: None,
            churn: None,
            contracts: false,
            root: Some(root),
            scope: Some("auth-service"),
            workspace_path: None,
        },
    )
    .unwrap();
    assert!(map_auth.text.contains("services/auth/src/lib.rs"));
    assert!(!map_auth.text.contains("web/src/index.ts"));
    assert!(!map_auth.text.contains("Controllers.cs"));

    // Test map scoped to frontend-web
    let map_web = rekh_code::build_repo_map_scoped(
        store.conn(),
        &graph,
        2000,
        &rekh_code::MapOptions {
            focus: None,
            churn: None,
            contracts: false,
            root: Some(root),
            scope: Some("frontend-web"),
            workspace_path: None,
        },
    )
    .unwrap();
    assert!(map_web.text.contains("web/src/index.ts"));
    assert!(!map_web.text.contains("services/auth"));
    assert!(!map_web.text.contains("Controllers.cs"));

    // Test map scoped to AgentForge.Api
    let map_api = rekh_code::build_repo_map_scoped(
        store.conn(),
        &graph,
        2000,
        &rekh_code::MapOptions {
            focus: None,
            churn: None,
            contracts: false,
            root: Some(root),
            scope: Some("AgentForge.Api"),
            workspace_path: None,
        },
    )
    .unwrap();
    assert!(map_api.text.contains("src/AgentForge.Api/Controllers.cs"));
    assert!(!map_api.text.contains("services/auth"));
    assert!(!map_api.text.contains("web/src"));
}

#[test]
fn test_3way_ast_merge_in_git_repo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let run_cmd = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {:?}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };

    run_cmd(&["init"]);
    run_cmd(&["config", "user.name", "Tester"]);
    run_cmd(&["config", "user.email", "tester@example.com"]);

    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    // 1. Initial base commit
    std::fs::write(
        src_dir.join("lib.rs"),
        "pub fn common_base() -> i32 {\n    0\n}\n",
    )
    .unwrap();
    run_cmd(&["add", "src/lib.rs"]);
    run_cmd(&["commit", "-m", "initial commit"]);

    // 2. Branch A: add feature_a at bottom
    run_cmd(&["checkout", "-b", "branch_a"]);
    std::fs::write(
        src_dir.join("lib.rs"),
        "pub fn common_base() -> i32 {\n    0\n}\n\npub fn feature_a() -> i32 {\n    10\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "branch A addition"]);

    // 3. Branch B: add feature_b at bottom (same line position)
    run_cmd(&["checkout", "master"]);
    run_cmd(&["checkout", "-b", "branch_b"]);
    std::fs::write(
        src_dir.join("lib.rs"),
        "pub fn common_base() -> i32 {\n    0\n}\n\npub fn feature_b() -> i32 {\n    20\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "branch B addition"]);

    // 4. Merge branch_a into branch_b: standard git merge produces a conflict
    let merge_res = std::process::Command::new("git")
        .args(["merge", "branch_a"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!merge_res.status.success(), "expected git merge conflict");

    let conflicted_content = std::fs::read_to_string(src_dir.join("lib.rs")).unwrap();
    assert!(
        conflicted_content.contains("<<<<<<<"),
        "must contain git conflict markers"
    );

    // 5. Run rekh AST merge
    let report = rekh_code::merge_conflicted_file(&src_dir.join("lib.rs")).unwrap();
    assert_eq!(report.conflicts_found, 1);
    assert_eq!(report.conflicts_resolved, 1);
    assert_eq!(report.conflicts_remaining, 0);
    assert!(report.success);

    // 6. Verify merged file contains both non-overlapping symbol additions and NO conflict markers
    let merged_content = std::fs::read_to_string(src_dir.join("lib.rs")).unwrap();
    assert!(!merged_content.contains("<<<<<<<"));
    assert!(!merged_content.contains("======="));
    assert!(!merged_content.contains(">>>>>>>"));
    assert!(merged_content.contains("pub fn common_base()"));
    assert!(merged_content.contains("pub fn feature_a()"));
    assert!(merged_content.contains("pub fn feature_b()"));
}

#[test]
fn test_3way_ast_merge_real_conflict_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let run_cmd = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {:?}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };

    run_cmd(&["init"]);
    run_cmd(&["config", "user.name", "Tester"]);
    run_cmd(&["config", "user.email", "tester@example.com"]);

    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn calculate() -> i32 {\n    0\n}\n",
    )
    .unwrap();
    run_cmd(&["add", "src/calc.rs"]);
    run_cmd(&["commit", "-m", "initial commit"]);

    run_cmd(&["checkout", "-b", "branch_a"]);
    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn calculate() -> i32 {\n    100\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "branch A modification"]);

    run_cmd(&["checkout", "master"]);
    run_cmd(&["checkout", "-b", "branch_b"]);
    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn calculate() -> i32 {\n    200\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "branch B modification"]);

    let _ = std::process::Command::new("git")
        .args(["merge", "branch_a"])
        .current_dir(root)
        .output();

    let conflicted = std::fs::read_to_string(src_dir.join("calc.rs")).unwrap();
    assert!(conflicted.contains("<<<<<<<"));

    // Both branches modified the SAME symbol 'calculate' -> real conflict!
    let report = rekh_code::merge_conflicted_file(&src_dir.join("calc.rs")).unwrap();
    assert_eq!(report.conflicts_found, 1);
    assert_eq!(report.conflicts_resolved, 0);
    assert_eq!(report.conflicts_remaining, 1);
    assert!(!report.success);

    // Conflict markers must be left untouched
    let preserved = std::fs::read_to_string(src_dir.join("calc.rs")).unwrap();
    assert!(preserved.contains("<<<<<<<"));
    assert!(preserved.contains("======="));
    assert!(preserved.contains(">>>>>>>"));
}

#[test]
fn test_3way_ast_merge_branch_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let run_cmd = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {:?}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };

    run_cmd(&["init"]);
    run_cmd(&["config", "user.name", "Tester"]);
    run_cmd(&["config", "user.email", "tester@example.com"]);

    let src_dir = root.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();

    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn base() -> i32 {\n    0\n}\n",
    )
    .unwrap();
    run_cmd(&["add", "src/calc.rs"]);
    run_cmd(&["commit", "-m", "initial commit"]);

    run_cmd(&["checkout", "-b", "feat_a"]);
    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn base() -> i32 {\n    0\n}\n\npub fn add_a() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "add a"]);

    run_cmd(&["checkout", "master"]);
    run_cmd(&["checkout", "-b", "feat_b"]);
    std::fs::write(
        src_dir.join("calc.rs"),
        "pub fn base() -> i32 {\n    0\n}\n\npub fn add_b() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    run_cmd(&["commit", "-am", "add b"]);

    let target_file = std::path::Path::new("src/calc.rs");
    let report = rekh_code::merge_branches(target_file, "feat_a", "feat_b", None, root).unwrap();
    assert_eq!(report.conflicts_resolved, 1);
    assert_eq!(report.conflicts_remaining, 0);
    assert!(report.success);

    let merged = std::fs::read_to_string(src_dir.join("calc.rs")).unwrap();
    assert!(merged.contains("pub fn base()"));
    assert!(merged.contains("pub fn add_a()"));
    assert!(merged.contains("pub fn add_b()"));
    assert!(!merged.contains("<<<<<<<"));
}

#[test]
fn test_golden_outline_all_fixtures() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    let fixtures = [
        ("tests/fixtures/rust/sample.rs", "pub fn new", "{ … [h:"),
        ("tests/fixtures/csharp/sample.cs", "Greet", "{ … [h:"),
        ("tests/fixtures/typescript/sample.ts", "greet", "{ … [h:"),
        ("tests/fixtures/python/sample.py", "def greet", "... [h:"),
        ("tests/fixtures/go/sample.go", "Greet", "{ … [h:"),
    ];

    for (fixture_path, expected_sig, expected_fold) in fixtures {
        let path = std::path::Path::new(fixture_path);
        let content = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {}: {}", fixture_path, e));
        let res = rekh_code::outline_file(path, &content, Some(&store), 1500)
            .unwrap_or_else(|e| panic!("failed to outline {}: {}", fixture_path, e));

        assert!(
            res.handles_count > 0,
            "{} should produce at least 1 handle",
            fixture_path
        );
        assert!(
            res.text.contains(expected_sig),
            "{} should retain signature '{}'",
            fixture_path,
            expected_sig
        );
        assert!(
            res.text.contains(expected_fold),
            "{} should contain folded marker '{}'",
            fixture_path,
            expected_fold
        );

        // Verify handle can be fetched from store and expanded
        let start_pos = res.text.find("[h:").unwrap() + 3;
        let end_pos = res.text[start_pos..].find(']').unwrap() + start_pos;
        let handle = &res.text[start_pos..end_pos];
        let blob = store.get(handle).unwrap();
        assert!(blob.is_some(), "handle {} must exist in blob store", handle);
    }
}

#[test]
fn test_golden_outline_directory_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let store = Store::open(root).unwrap();

    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();

    std::fs::write(
        src.join("alpha.rs"),
        "pub fn alpha_one() -> i32 {\n    1\n}\npub fn alpha_two() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    std::fs::write(
        src.join("beta.rs"),
        "pub fn beta_func() -> String {\n    \"hello\".to_string()\n}\n",
    )
    .unwrap();

    let res = rekh_code::outline_target(&src, root, Some(&store), 1500).unwrap();
    match res {
        rekh_code::OutlineResult::Directory(d) => {
            assert_eq!(d.total_files, 2);
            assert_eq!(d.elided_files, 0);
            assert!(d.text.contains("alpha_one"));
            assert!(d.text.contains("alpha_two"));
            assert!(d.text.contains("beta_func"));
            assert!(d.text.contains("[h:"));
        }
        _ => panic!("Expected Directory outline result"),
    }
}
