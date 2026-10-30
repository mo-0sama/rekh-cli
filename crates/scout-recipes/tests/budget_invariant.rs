use scout_brief::{apply_delta, render_markdown, BriefSnapshot};
use scout_pack::tokens;
use scout_recipes::{load_builtin_recipes, run_recipe_or_route};
use scout_store::Store;
use std::fs;
use tempfile::tempdir;

#[test]
fn test_budget_invariant_across_recipes_and_budgets() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Create a realistic multi-file fixture repo
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
pub struct RouterService {
    pub name: String,
}

impl RouterService {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_string() }
    }

    pub fn resolve_route(&self, path: &str) -> Option<String> {
        if path.starts_with("/api") {
            Some(format!("Route to API: {}", self.name))
        } else {
            None
        }
    }
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/main.rs"),
        r#"
use fixture::RouterService;

fn main() {
    let router = RouterService::new("main-router");
    println!("{:?}", router.resolve_route("/api/test"));
}
"#,
    )
    .unwrap();

    // Initialize git repository
    let _ = std::process::Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output();
    let _ = std::process::Command::new("git")
        .args(["config", "user.name", "test"])
        .current_dir(root)
        .output();
    let _ = std::process::Command::new("git")
        .args(["config", "user.email", "test@test.com"])
        .current_dir(root)
        .output();
    let _ = std::process::Command::new("git")
        .args(["add", "."])
        .current_dir(root)
        .output();
    let _ = std::process::Command::new("git")
        .args(["commit", "-m", "initial commit"])
        .current_dir(root)
        .output();

    // Index the fixture repo
    let index = scout_index::Index::open(root).expect("open index");
    index.refresh().expect("refresh index");
    scout_code::index_code(index.store(), root).expect("index code");

    let budgets = [300, 800, 1500, 4000];
    let all_recipes = load_builtin_recipes();
    let read_only_safe_recipes: Vec<&str> = all_recipes
        .iter()
        .filter(|r| !r.steps.iter().any(|s| s.tool == "run"))
        .map(|r| r.name.as_str())
        .collect();

    for &budget in &budgets {
        // 1. Every read-only-safe recipe
        for &recipe_name in &read_only_safe_recipes {
            let task_query = match recipe_name {
                "find" => "find RouterService in codebase",
                "explore" => "explore codebase architecture and structure",
                "impact" => "references to RouterService",
                "research" => "research documentation on Rust channels",
                "onboard" => "new engineer walkthrough of project",
                "git-review" => "review working changes",
                _ => "inspect code",
            };

            let brief = run_recipe_or_route(root, task_query, Some(recipe_name), budget, true)
                .unwrap_or_else(|e| {
                    panic!(
                        "recipe '{}' failed at budget {}: {}",
                        recipe_name, budget, e
                    )
                });

            let rendered = render_markdown(&brief);
            let counted = tokens::count(&rendered);

            assert!(
                counted <= budget,
                "Recipe '{}' exceeded budget {} (rendered: {} tokens)",
                recipe_name,
                budget,
                counted
            );
            assert_eq!(
                brief.stats.packed_tokens, counted,
                "Recipe '{}' packed_tokens mismatch at budget {}: stats={} vs counted={}",
                recipe_name, budget, brief.stats.packed_tokens, counted
            );
            assert!(
                brief.stats.raw_tokens >= brief.stats.packed_tokens,
                "Recipe '{}' raw_tokens ({}) must be >= packed_tokens ({}) at budget {}",
                recipe_name,
                brief.stats.raw_tokens,
                brief.stats.packed_tokens,
                budget
            );
        }

        // 2. Read-only fallback (diagnose-build routed under read_only -> falls back to find + map)
        {
            let brief = run_recipe_or_route(root, "fix the build", None, budget, true)
                .unwrap_or_else(|e| {
                    panic!("read-only fallback failed at budget {}: {}", budget, e)
                });

            let rendered = render_markdown(&brief);
            let counted = tokens::count(&rendered);

            assert!(
                counted <= budget,
                "Read-only fallback exceeded budget {} (rendered: {} tokens)",
                budget,
                counted
            );
            assert_eq!(
                brief.stats.packed_tokens, counted,
                "Read-only fallback packed_tokens mismatch at budget {}: stats={} vs counted={}",
                budget, brief.stats.packed_tokens, counted
            );
            assert!(
                brief.stats.raw_tokens >= brief.stats.packed_tokens,
                "Read-only fallback raw_tokens ({}) must be >= packed_tokens ({}) at budget {}",
                brief.stats.raw_tokens,
                brief.stats.packed_tokens,
                budget
            );
        }

        // 3. Delta briefs (--session second turn)
        {
            let brief_turn1 = run_recipe_or_route(
                root,
                "explore codebase structure",
                Some("explore"),
                budget,
                true,
            )
            .expect("turn 1 explore");

            let snap1 = BriefSnapshot::from_brief(&brief_turn1);
            let store = Store::open(root).expect("open store");
            let session_id = format!("budget_inv_session_{}", budget);
            store
                .set_session_brief(&session_id, &serde_json::to_string(&snap1).unwrap())
                .unwrap();

            let mut brief_turn2 = run_recipe_or_route(
                root,
                "explore codebase structure",
                Some("explore"),
                budget,
                true,
            )
            .expect("turn 2 explore");

            apply_delta(&mut brief_turn2, &snap1);

            let rendered2 = render_markdown(&brief_turn2);
            let counted2 = tokens::count(&rendered2);

            assert!(
                counted2 <= budget,
                "Delta brief exceeded budget {} (rendered: {} tokens)",
                budget,
                counted2
            );
            assert_eq!(
                brief_turn2.stats.packed_tokens, counted2,
                "Delta brief packed_tokens mismatch at budget {}: stats={} vs counted={}",
                budget, brief_turn2.stats.packed_tokens, counted2
            );
            assert!(
                brief_turn2.stats.raw_tokens >= brief_turn2.stats.packed_tokens,
                "Delta brief raw_tokens ({}) must be >= packed_tokens ({}) at budget {}",
                brief_turn2.stats.raw_tokens,
                brief_turn2.stats.packed_tokens,
                budget
            );
        }
    }
}
