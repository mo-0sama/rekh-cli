use rekh_brief::render_markdown;
use rekh_index::Index;
use rekh_recipes::detect::detect_project;
use rekh_recipes::executor::{execute_recipe, ExecutionContext};
use rekh_recipes::route::{route_intent, RouteDecision};
use rekh_recipes::schema::load_builtin_recipes;
use rekh_store::Store;
use std::fs;
use tempfile::tempdir;

#[test]
fn test_project_autodetection() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Cargo.toml
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"test\"\n").unwrap();
    let info = detect_project(root);
    assert_eq!(info.project_type, "rust");
    assert_eq!(info.build_command.as_deref(), Some("cargo build"));
    assert_eq!(info.test_command.as_deref(), Some("cargo test"));

    // Cleanup and test .NET
    fs::remove_file(root.join("Cargo.toml")).unwrap();
    fs::write(root.join("App.sln"), "").unwrap();
    let info = detect_project(root);
    assert_eq!(info.project_type, "dotnet");
    assert_eq!(info.build_command.as_deref(), Some("dotnet build"));
    assert_eq!(info.test_command.as_deref(), Some("dotnet test"));

    // Cleanup and test Node
    fs::remove_file(root.join("App.sln")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"scripts": {"build": "tsc", "test": "jest"}}"#,
    )
    .unwrap();
    let info = detect_project(root);
    assert_eq!(info.project_type, "node");
    assert_eq!(info.build_command.as_deref(), Some("npm run build"));
    assert_eq!(info.test_command.as_deref(), Some("npm test"));

    // Cleanup and test Python
    fs::remove_file(root.join("package.json")).unwrap();
    fs::write(root.join("pyproject.toml"), "").unwrap();
    let info = detect_project(root);
    assert_eq!(info.project_type, "python");
    assert_eq!(info.test_command.as_deref(), Some("pytest"));

    // Cleanup and test Go
    fs::remove_file(root.join("pyproject.toml")).unwrap();
    fs::write(root.join("go.mod"), "module example.com/m\n").unwrap();
    let info = detect_project(root);
    assert_eq!(info.project_type, "go");
    assert_eq!(info.build_command.as_deref(), Some("go build ./..."));
    assert_eq!(info.test_command.as_deref(), Some("go test ./..."));
}

#[test]
fn test_labeled_40_task_phrasings_intent_routing() {
    let recipes = load_builtin_recipes();

    // Labeled set of 40 realistic task phrasings across the 8 recipes:
    let labeled_tasks: &[(&str, &str)] = &[
        // diagnose-build (5)
        ("fix the build errors in router", "diagnose-build"),
        (
            "why does it not compile after recent changes?",
            "diagnose-build",
        ),
        ("compile failure in engine core", "diagnose-build"),
        ("the build is broken on main", "diagnose-build"),
        (
            "diagnose compiler errors in task executor",
            "diagnose-build",
        ),
        // diagnose-tests (5)
        ("fix failing tests in supervisor", "diagnose-tests"),
        ("why are tests failing in router service?", "diagnose-tests"),
        ("test suite broken after merge", "diagnose-tests"),
        ("debug unit test failure in memory store", "diagnose-tests"),
        ("run and fix tests in adapter registry", "diagnose-tests"),
        // git-review (5)
        ("review git changes before committing", "git-review"),
        ("summarize diff on working tree", "git-review"),
        ("what changed in git since last commit?", "git-review"),
        ("code review my uncommitted changes", "git-review"),
        ("inspect staged git changes", "git-review"),
        // explore (5)
        ("explore the codebase and architecture", "explore"),
        (
            "understand high level architecture of this project",
            "explore",
        ),
        (
            "what does this repo do and how is it structured?",
            "explore",
        ),
        ("give me a tour of the code and modules", "explore"),
        ("explore project structure and directory layout", "explore"),
        // find (5)
        ("find where RouterService is defined", "find"),
        ("where is implementation of TaskWorkerExecutor?", "find"),
        ("locate function calculate_score", "find"),
        ("search codebase for IAgentAdapter", "find"),
        ("find code for PageRank graph building", "find"),
        // impact (5)
        ("what is the impact of changing IRouterService?", "impact"),
        ("find all usages of ContextManager", "impact"),
        ("who calls ResolveRouteAsync?", "impact"),
        ("callers of build_repo_map across repo", "impact"),
        ("breaking change blast radius analysis for Store", "impact"),
        // research (5)
        ("research library documentation for reqwest", "research"),
        (
            "web search for rust tokio broadcast channel examples",
            "research",
        ),
        ("look up api docs online for Tantivy 0.27", "research"),
        ("search web for solution to sqlite WAL error", "research"),
        (
            "research online documentation for tree-sitter C# grammar",
            "research",
        ),
        // onboard (5)
        ("onboard to this project as a new developer", "onboard"),
        ("getting started with this repository", "onboard"),
        ("first time setup and codebase walkthrough", "onboard"),
        (
            "new developer onboarding and project conventions",
            "onboard",
        ),
        ("how to work on this repo and run conventions", "onboard"),
    ];

    assert_eq!(
        labeled_tasks.len(),
        40,
        "Must have exactly 40 labeled tasks"
    );

    let mut correct = 0;
    for (task, expected_recipe) in labeled_tasks {
        match route_intent(task, &recipes) {
            RouteDecision::Selected {
                ref recipe,
                confidence,
            } => {
                if recipe.name == *expected_recipe {
                    correct += 1;
                } else {
                    println!(
                        "MISMATCH: task '{}' -> expected '{}', got '{}' (conf: {:.2})",
                        task, expected_recipe, recipe.name, confidence
                    );
                }
            }
            RouteDecision::Ambiguous { ref top_candidates } => {
                println!(
                    "AMBIGUOUS: task '{}' -> expected '{}', top candidate was '{:?}'",
                    task,
                    expected_recipe,
                    top_candidates.first()
                );
            }
        }
    }

    let accuracy = correct as f64 / labeled_tasks.len() as f64;
    println!(
        "Intent routing accuracy: {}/40 ({:.1}%)",
        correct,
        accuracy * 100.0
    );

    // Acceptance criteria: correct recipe >= 85% (at least 34/40)
    assert!(
        accuracy >= 0.85,
        "Intent routing accuracy must be >= 85%, got {:.1}% ({}/{})",
        accuracy * 100.0,
        correct,
        labeled_tasks.len()
    );
}

#[test]
fn test_builtin_recipes_loaded() {
    let recipes = load_builtin_recipes();
    assert_eq!(recipes.len(), 8);

    let names: Vec<&str> = recipes.iter().map(|r| r.name.as_str()).collect();
    assert!(names.contains(&"explore"));
    assert!(names.contains(&"find"));
    assert!(names.contains(&"impact"));
    assert!(names.contains(&"diagnose-build"));
    assert!(names.contains(&"diagnose-tests"));
    assert!(names.contains(&"git-review"));
    assert!(names.contains(&"research"));
    assert!(names.contains(&"onboard"));
}

#[test]
fn test_golden_diagnose_build_on_broken_rust_crate() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    fs::write(
        root.join("Cargo.toml"),
        r#"[package]
name = "broken_crate"
version = "0.1.0"
edition = "2021"
"#,
    )
    .unwrap();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/main.rs"),
        r#"fn main() {
    let broken_var: i32 = "not a number";
    println!("{}", broken_var);
}
"#,
    )
    .unwrap();

    let store = Store::open(root).unwrap();
    let index = Index::open(root).unwrap();
    index.refresh().unwrap();

    let project_info = detect_project(root);
    assert_eq!(project_info.build_command.as_deref(), Some("cargo build"));

    let recipes = load_builtin_recipes();
    let recipe = recipes.iter().find(|r| r.name == "diagnose-build").unwrap();

    let ctx = ExecutionContext {
        root,
        task: "fix compile errors in main",
        query: "fix compile errors in main".to_string(),
        budget: 2000,
        project_info,
        store: Some(store),
        incomplete_index: None,
    };

    let brief = execute_recipe(recipe, &ctx).expect("execute diagnose-build");
    let rendered = render_markdown(&brief);

    assert!(
        rendered.contains("mismatched types") || rendered.contains("E0308"),
        "Brief must contain compiler diagnostic error code or message: {rendered}"
    );
    assert!(
        rendered.contains("broken_var"),
        "Brief must contain expanded source window around error: {rendered}"
    );
}

#[test]
fn test_golden_diagnose_tests_with_failing_test_resolution() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[test]
fn test_bad() {
    assert_eq!(add(1, 1), 3);
}
"#,
    )
    .unwrap();

    let store = Store::open(root).unwrap();
    let index = Index::open(root).unwrap();
    index.refresh().unwrap();

    let mut project_info = detect_project(root);
    // Use an echo command simulating cargo test failure output with failure detail location
    project_info.test_command = Some(
        r#"sh -c "printf 'running 1 test\ntest tests::test_bad ... FAILED\n\nfailures:\n\n---- tests::test_bad stdout ----\nthread '\''tests::test_bad'\'' panicked at src/lib.rs:7:5:\nassertion \`left == right\` failed\n  left: 2\n right: 3\n\nfailures:\n    tests::test_bad\n\ntest result: FAILED. 0 passed; 1 failed;\n'; exit 101""#.to_string()
    );

    let recipes = load_builtin_recipes();
    let recipe = recipes.iter().find(|r| r.name == "diagnose-tests").unwrap();

    let ctx = ExecutionContext {
        root,
        task: "fix failing tests in lib",
        query: "fix failing tests in lib".to_string(),
        budget: 2000,
        project_info,
        store: Some(store),
        incomplete_index: None,
    };

    let brief = execute_recipe(recipe, &ctx).expect("execute diagnose-tests");
    let rendered = render_markdown(&brief);

    assert!(
        rendered.contains("FAILED tests::test_bad"),
        "Brief must contain failing test summary: {rendered}"
    );
    assert!(
        rendered.contains("test_bad") && rendered.contains("assert_eq!"),
        "Brief must expand the source window for the failing test: {rendered}"
    );
}

#[test]
fn test_golden_unknown_project_type() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let store = Store::open(root).unwrap();
    let project_info = detect_project(root);
    assert_eq!(project_info.project_type, "unknown");
    assert!(project_info.build_command.is_none());
    assert!(project_info.test_command.is_none());

    let recipes = load_builtin_recipes();
    let recipe = recipes.iter().find(|r| r.name == "diagnose-build").unwrap();

    let ctx = ExecutionContext {
        root,
        task: "diagnose build",
        query: "diagnose build".to_string(),
        budget: 2000,
        project_info,
        store: Some(store),
        incomplete_index: None,
    };

    let brief = execute_recipe(recipe, &ctx).expect("execute diagnose-build on unknown project");
    let rendered = render_markdown(&brief);

    assert!(
        rendered.contains("no build/test command detected for project"),
        "Brief must report that run was skipped due to unknown project type: {rendered}"
    );
}

#[test]
fn test_read_only_brief_enforcement() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let _store = Store::open(root).unwrap();

    // 1. Explicitly requesting a recipe with a run step fails under read_only
    let err =
        rekh_recipes::run_recipe_or_route(root, "fix build", Some("diagnose-build"), 2000, true);
    assert!(
        err.is_err(),
        "Must fail when explicitly running a recipe with 'run' step under read_only"
    );
    let msg = err.err().unwrap().to_string();
    assert!(
        msg.contains("requires executing commands"),
        "Error message should explain: {msg}"
    );

    // 2. Unforced task under read_only should route only to read-only recipes
    let brief = rekh_recipes::run_recipe_or_route(
        root,
        "understand codebase architecture",
        None,
        2000,
        true,
    )
    .expect("read-only unforced route should succeed");
    let rendered = render_markdown(&brief);
    assert!(rendered.contains("Brief"));
}

#[test]
fn test_read_only_brief_incomplete_index_reporting() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    for i in 0..25 {
        std::fs::write(
            root.join(format!("file_{}.rs", i)),
            format!("pub fn f_{}() {{}}", i),
        )
        .unwrap();
    }

    // Call with index_budget_ms = 0 to simulate cold index budget timeout
    let brief = rekh_recipes::run_recipe_or_route_with_index_budget(
        root,
        "explore codebase architecture",
        None,
        2000,
        true,
        Some(0),
    )
    .expect("read-only brief should succeed even with partial index");

    let rendered = render_markdown(&brief);
    assert!(
        rendered.contains("index incomplete"),
        "Rendered brief should contain 'index incomplete', got:\n{}",
        rendered
    );
}

#[test]
fn test_read_only_fix_the_build_fallback_to_find() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    fs::write(
        root.join("build.rs"),
        "fn build() {\n    println!(\"building project\");\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let brief = rekh_recipes::run_recipe_or_route(root, "fix the build", None, 2000, true)
        .expect("read-only brief should succeed");

    assert!(brief.evidence, "brief.evidence must be true");
    assert!(
        brief.stats.raw_tokens > 0,
        "brief.stats.raw_tokens must be > 0"
    );

    let rendered = render_markdown(&brief);
    assert!(
        !rendered.contains("Suggested Recipes"),
        "Must not contain Suggested Recipes in read-only mode"
    );
    assert!(
        rendered.contains("build"),
        "Rendered brief should contain hits for build: {rendered}"
    );
}

#[derive(serde::Deserialize)]
struct RoutingEvalFile {
    task: Vec<RoutingEvalTask>,
}

#[derive(serde::Deserialize)]
struct RoutingEvalTask {
    id: String,
    query: String,
    expected_recipe: String,
    #[serde(default)]
    read_only: bool,
}

#[test]
fn test_eval_routing_toml() {
    let toml_str = include_str!("../../../eval/routing.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();

    for t in &file.task {
        let mut available = all_recipes.clone();
        if t.read_only {
            available.retain(|r| !r.steps.iter().any(|s| s.tool == "run"));
        }
        let unconstrained = route_intent(&t.query, &all_recipes);
        let would_run = match &unconstrained {
            RouteDecision::Selected { recipe, .. } => recipe.steps.iter().any(|s| s.tool == "run"),
            RouteDecision::Ambiguous { .. } => false,
        };
        let decision = route_intent(&t.query, &available);
        let resolved =
            if t.read_only && (would_run || matches!(decision, RouteDecision::Ambiguous { .. })) {
                "find".to_string()
            } else {
                match decision {
                    RouteDecision::Selected { recipe, .. } => recipe.name,
                    RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
                }
            };

        let ok = resolved == t.expected_recipe;
        if ok {
            passed += 1;
        } else {
            eprintln!(
                "FAIL: task '{}' (query: '{}', read_only: {}) -> got '{}', expected '{}'",
                t.id, t.query, t.read_only, resolved, t.expected_recipe
            );
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!("Routing Eval Accuracy: {}/{} ({:.1}%)", passed, total, acc);
    assert!(
        acc >= 80.0,
        "Routing accuracy must be at least 80%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_heldout_toml() {
    let toml_str = include_str!("../../../eval/routing_heldout.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_heldout.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();

    for t in &file.task {
        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match decision {
            RouteDecision::Selected { recipe, .. } => recipe.name,
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = resolved == t.expected_recipe;
        if ok {
            passed += 1;
        } else {
            println!(
                "HELDOUT BEFORE FAIL: task '{}' (query: '{}') -> got '{}', expected '{}'",
                t.id, t.query, resolved, t.expected_recipe
            );
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Held-Out Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    assert!(
        acc >= 65.0,
        "Held-out routing accuracy must be >= 65%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_blind_toml() {
    let toml_str = include_str!("../../../eval/routing_blind.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_blind.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();

    for t in &file.task {
        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match decision {
            RouteDecision::Selected { recipe, .. } => recipe.name,
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = resolved == t.expected_recipe;
        if ok {
            passed += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!("Blind Routing Accuracy: {}/{} ({:.1}%)", passed, total, acc);
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 75.0,
        "Blind routing accuracy target is >= 75%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_blind2_toml() {
    let toml_str = include_str!("../../../eval/routing_blind2.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_blind2.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();
    let mut per_recipe: std::collections::HashMap<String, (usize, usize)> =
        std::collections::HashMap::new();

    for t in &file.task {
        let entry = per_recipe
            .entry(t.expected_recipe.clone())
            .or_insert((0, 0));
        entry.1 += 1;

        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match &decision {
            RouteDecision::Selected { recipe, confidence } => {
                format!("{} (conf: {:.2})", recipe.name, confidence)
            }
            RouteDecision::Ambiguous { top_candidates } => {
                format!("ambiguous ({:?})", top_candidates)
            }
        };
        let res_name = match &decision {
            RouteDecision::Selected { recipe, .. } => recipe.name.clone(),
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = res_name == t.expected_recipe;
        if ok {
            passed += 1;
            entry.0 += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Blind-2 Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    println!("Breakdown by recipe:");
    for (recipe, (p, tot)) in &per_recipe {
        println!(
            "  - {}: {}/{} ({:.1}%)",
            recipe,
            p,
            tot,
            (*p as f64 / *tot as f64) * 100.0
        );
    }
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 65.0,
        "Blind-2 routing accuracy floor is >= 65%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_blind3_toml() {
    let toml_str = include_str!("../../../eval/routing_blind3.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_blind3.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();
    let mut per_recipe: std::collections::HashMap<String, (usize, usize)> =
        std::collections::HashMap::new();

    for t in &file.task {
        let entry = per_recipe
            .entry(t.expected_recipe.clone())
            .or_insert((0, 0));
        entry.1 += 1;

        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match &decision {
            RouteDecision::Selected { recipe, confidence } => {
                format!("{} (conf: {:.2})", recipe.name, confidence)
            }
            RouteDecision::Ambiguous { top_candidates } => {
                format!("ambiguous ({:?})", top_candidates)
            }
        };
        let res_name = match &decision {
            RouteDecision::Selected { recipe, .. } => recipe.name.clone(),
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = res_name == t.expected_recipe;
        if ok {
            passed += 1;
            entry.0 += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Blind-3 Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 75.0,
        "Blind-3 routing accuracy target is >= 75%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_arabic_toml() {
    let toml_str = include_str!("../../../eval/routing_arabic.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_arabic.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();
    let mut per_recipe: std::collections::HashMap<String, (usize, usize)> =
        std::collections::HashMap::new();

    for t in &file.task {
        let entry = per_recipe
            .entry(t.expected_recipe.clone())
            .or_insert((0, 0));
        entry.1 += 1;

        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match &decision {
            RouteDecision::Selected { recipe, confidence } => {
                format!("{} (conf: {:.2})", recipe.name, confidence)
            }
            RouteDecision::Ambiguous { top_candidates } => {
                format!("ambiguous ({:?})", top_candidates)
            }
        };
        let res_name = match &decision {
            RouteDecision::Selected { recipe, .. } => recipe.name.clone(),
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = res_name == t.expected_recipe;
        if ok {
            passed += 1;
            entry.0 += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Arabic blind Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 75.0,
        "Arabic blind routing accuracy target is >= 75%, got {:.1}%",
        acc
    );
}

#[test]
#[ignore = "burned: Round 2 queries were copied into exemplars; kept to report the score, not to gate"]
fn test_eval_routing_arabic2_toml() {
    let toml_str = include_str!("../../../eval/routing_arabic2.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_arabic2.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();

    for t in &file.task {
        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match &decision {
            RouteDecision::Selected { recipe, confidence } => {
                format!("{} (conf: {:.2})", recipe.name, confidence)
            }
            RouteDecision::Ambiguous { top_candidates } => {
                format!("ambiguous ({:?})", top_candidates)
            }
        };
        let res_name = match &decision {
            RouteDecision::Selected { recipe, .. } => recipe.name.clone(),
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = res_name == t.expected_recipe;
        if ok {
            passed += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Arabic blind Round 2 Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 75.0,
        "Arabic round 2 routing accuracy target is >= 75%, got {:.1}%",
        acc
    );
}

#[test]
fn test_eval_routing_arabic3_toml() {
    let toml_str = include_str!("../../../eval/routing_arabic3.toml");
    let file: RoutingEvalFile = toml::from_str(toml_str).expect("parse routing_arabic3.toml");
    let all_recipes = load_builtin_recipes();

    let mut passed = 0;
    let total = file.task.len();
    let mut failures = Vec::new();

    for t in &file.task {
        let decision = route_intent(&t.query, &all_recipes);
        let resolved = match &decision {
            RouteDecision::Selected { recipe, confidence } => {
                format!("{} (conf: {:.2})", recipe.name, confidence)
            }
            RouteDecision::Ambiguous { top_candidates } => {
                format!("ambiguous ({:?})", top_candidates)
            }
        };
        let res_name = match &decision {
            RouteDecision::Selected { recipe, .. } => recipe.name.clone(),
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };

        let ok = res_name == t.expected_recipe;
        if ok {
            passed += 1;
        } else {
            failures.push((
                t.id.clone(),
                t.query.clone(),
                resolved,
                t.expected_recipe.clone(),
            ));
        }
    }

    let acc = (passed as f64 / total as f64) * 100.0;
    println!(
        "Arabic blind Round 3 Routing Accuracy: {}/{} ({:.1}%)",
        passed, total, acc
    );
    for (id, q, got, exp) in &failures {
        println!(
            "  FAIL [{}]: \"{}\" -> got '{}', expected '{}'",
            id, q, got, exp
        );
    }
    assert!(
        acc >= 75.0,
        "Arabic round 2 routing accuracy target is >= 75%, got {:.1}%",
        acc
    );
}

#[test]
fn test_v3_routing_general_phrasings() {
    let recipes = load_builtin_recipes();

    // 1. link/publish failures -> diagnose-build
    let build_cases = [
        "cannot link object files during final step",
        "linking step fails with unresolved external symbol",
        "dotnet publish dies with error code 1",
        "publish failed in release container build",
    ];
    for query in build_cases {
        let dec = route_intent(query, &recipes);
        let name = match dec {
            RouteDecision::Selected { recipe, .. } => recipe.name,
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };
        assert_eq!(
            name, "diagnose-build",
            "Query '{}' should route to diagnose-build, got '{}'",
            query, name
        );
    }

    // 2. HTTP status mismatch -> diagnose-tests
    let test_cases = [
        "controller test received status code mismatch expected 204 got 500",
        "integration tests show expected 201 but got 403",
        "api spec failed with http status 500 in auth test",
    ];
    for query in test_cases {
        let dec = route_intent(query, &recipes);
        let name = match dec {
            RouteDecision::Selected { recipe, .. } => recipe.name,
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };
        assert_eq!(
            name, "diagnose-tests",
            "Query '{}' should route to diagnose-tests, got '{}'",
            query, name
        );
    }

    // 3. "break anything" / "references" + identifier -> impact (beats find default)
    let impact_cases = [
        "will modifying TaskDispatcher break anything in scheduler",
        "does deleting MemoryService break any downstream callers",
        "find all references to IAgentAdapter across the repo",
        "all callers of ResolveRoute in RouterService",
    ];
    for query in impact_cases {
        let dec = route_intent(query, &recipes);
        let name = match dec {
            RouteDecision::Selected { recipe, .. } => recipe.name,
            RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
        };
        assert_eq!(
            name, "impact",
            "Query '{}' should route to impact, got '{}'",
            query, name
        );
    }
}

#[test]
fn test_shadow_runner_warm_hit_in_recipe_executor() {
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"dummy\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();

    let server = Arc::new(rekh_daemon::server::DaemonServer::new(root.clone()).unwrap());
    server.refresh_all().unwrap();

    let diag = rekh_core::Diagnostic {
        severity: rekh_core::Severity::Error,
        code: Some("E0433".to_string()),
        file: Some("src/main.rs".to_string()),
        line: Some(5),
        col: Some(9),
        message: "failed to resolve: use of undeclared crate or module".to_string(),
    };
    server.shadow().set_warm_diagnostics(vec![diag]);

    let srv = server.clone();
    let server_thread = thread::spawn(move || {
        let _ = srv.run();
    });

    // Wait for daemon socket to be ready
    let mut connected = false;
    for _ in 0..1500 {
        if rekh_daemon::client::DaemonClient::connect(&root, Duration::from_millis(50)).is_some() {
            connected = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(connected, "daemon did not accept connections within 30s");

    // Run diagnose-build through recipes executor
    let start = Instant::now();
    let brief = rekh_recipes::run_recipe_or_route(
        &root,
        "fix the build",
        Some("diagnose-build"),
        2000,
        false,
    )
    .unwrap();
    let elapsed = start.elapsed();
    println!("Recipe execution with shadow warm hit: {:?}", elapsed);

    assert!(
        // The assertions below prove the warm diagnostics were used; this bound only catches a
        // cold diagnosis run (seconds). A tighter one flakes under load.
        elapsed
            < Duration::from_millis(
                1000 * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                }
            ),
        "Warm recipe execution should not run a cold diagnosis, took {:?}",
        elapsed
    );

    // Assert that warm diagnostics were used
    let rendered = render_markdown(&brief);
    assert!(
        rendered.contains("Warm check found 1 diagnostics (shadow runner)")
            || rendered.contains("E0433")
    );

    // Cleanup daemon
    server
        .shutdown_flag()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = rekh_daemon::client::DaemonClient::connect(&root, Duration::from_millis(50));
    let _ = server_thread.join();
}

#[test]
fn test_markov_handle_inlining_decision_and_budget() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let store = Store::open(root).unwrap();

    let verbose_log = "VERBOSE BUILD LOG: thread 'main' panicked at 'assertion failed: 1 == 2'\nstack backtrace:\n  0: std::panicking::begin_panic\n";
    let handle = store
        .put("build_raw", "cargo build", verbose_log.as_bytes())
        .unwrap();

    let make_brief = |h: Option<String>| {
        let mut sec = rekh_core::Section::new("$ cargo build · exit 101", false);
        sec.items
            .push(rekh_core::Item::new("error[E0425]: cannot find value", 1.0));
        sec.handle = h;
        sec.elided = 3;
        rekh_brief::assemble("fix build", vec![sec], 500, 2000, 10)
    };

    // 1. Initial emit: P = (0 + 1) / (1 + 2) = 0.333 < 0.75 -> Handle MUST NOT be inlined
    let mut brief1 = make_brief(Some(handle.clone()));
    rekh_recipes::record_and_apply_markov_inlining(
        Some(&store),
        "diagnose-build",
        &mut brief1,
        2000,
    );
    assert_eq!(
        brief1.sections[0].handle.as_deref(),
        Some(handle.as_str()),
        "Initial handle must not be inlined"
    );
    assert!(!brief1.sections[0]
        .items
        .iter()
        .any(|it| it.text.contains("VERBOSE BUILD LOG")));

    // 2. Expand handle twice: Expands = 2, Emits = 1 -> P = (2 + 1) / (1 + 2) = 1.0 >= 0.75
    store.record_handle_expand(&handle).unwrap();
    store.record_handle_expand(&handle).unwrap();

    let p = store
        .get_expand_probability("diagnose-build", "E0425", "section_raw")
        .unwrap();
    assert!(p >= 0.75, "Probability must be >= 0.75, got {p}");

    // 3. With P >= 0.75 and budget 2000 -> Content MUST be inlined!
    let mut brief2 = make_brief(Some(handle.clone()));
    rekh_recipes::record_and_apply_markov_inlining(
        Some(&store),
        "diagnose-build",
        &mut brief2,
        2000,
    );
    assert!(
        brief2.sections[0].handle.is_none(),
        "Handle must be removed upon inlining"
    );
    assert_eq!(brief2.sections[0].elided, 0);
    assert!(
        brief2.sections[0]
            .items
            .iter()
            .any(|it| it.text.contains("VERBOSE BUILD LOG")),
        "Content must be pre-inlined"
    );

    // 4. Budget limit test: when budget is 5 tokens, inlining must be skipped to avoid budget overflow
    let mut brief3 = make_brief(Some(handle.clone()));
    rekh_recipes::record_and_apply_markov_inlining(Some(&store), "diagnose-build", &mut brief3, 5);
    assert_eq!(
        brief3.sections[0].handle.as_deref(),
        Some(handle.as_str()),
        "Budget limit must prevent inlining"
    );
}

#[test]
fn test_recipe_toml_quotas_and_adaptive_budget_split() {
    let toml_str = r#"
name = "custom-diagnose"
description = "Diagnose compilation and test errors with adaptive section quotas"
exemplars = ["custom build test"]

[quotas]
diagnostics = 0.70
source = 0.30

[[step]]
id = "build"
tool = "run"
args = { command = "cargo check" }
"#;

    let recipe: rekh_recipes::Recipe =
        toml::from_str(toml_str).expect("deserialize recipe with quotas");
    assert_eq!(recipe.name, "custom-diagnose");
    assert_eq!(recipe.quotas.get("diagnostics").copied(), Some(0.70));
    assert_eq!(recipe.quotas.get("source").copied(), Some(0.30));

    let quotas = recipe.get_quotas();
    assert_eq!(quotas.get("diagnostics").copied(), Some(0.70));
    assert_eq!(quotas.get("source").copied(), Some(0.30));

    // Verify built-in recipe defaults
    let explore = load_builtin_recipes()
        .into_iter()
        .find(|r| r.name == "explore")
        .unwrap();
    let explore_quotas = explore.get_quotas();
    assert_eq!(explore_quotas.get("map").copied(), Some(0.70));
    assert_eq!(explore_quotas.get("docs").copied(), Some(0.30));
}
