use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub exemplars: Vec<String>,
    #[serde(rename = "step", default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub quotas: HashMap<String, f64>,
}

impl Recipe {
    /// Returns per-recipe section quotas from TOML, or adaptive defaults by recipe intent.
    pub fn get_quotas(&self) -> HashMap<String, f64> {
        if !self.quotas.is_empty() {
            return self.quotas.clone();
        }
        let mut map = HashMap::new();
        match self.name.as_str() {
            "diagnose-build" | "diagnose-tests" => {
                map.insert("diagnostics".to_string(), 0.70);
                map.insert("source".to_string(), 0.30);
            }
            "explore" => {
                map.insert("map".to_string(), 0.70);
                map.insert("docs".to_string(), 0.30);
            }
            "onboard" => {
                map.insert("map".to_string(), 0.60);
                map.insert("docs".to_string(), 0.40);
            }
            _ => {}
        }
        map
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub tool: String,
    #[serde(default)]
    pub args: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub needs: Vec<String>,
    pub for_each: Option<String>,
}

pub fn load_all_recipes(root: &Path) -> Vec<Recipe> {
    let mut recipes_map = HashMap::new();

    // 1. Built-in recipes
    for recipe in load_builtin_recipes() {
        recipes_map.insert(recipe.name.clone(), recipe);
    }

    // 2. Global recipes: ~/.rekh/recipes (or legacy ~/.scout/recipes)/*.toml
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let global_dir = scout_core::paths::home_state_dir(&PathBuf::from(home)).join("recipes");
        load_dir_recipes(&global_dir, &mut recipes_map);
    }

    // 3. Workspace recipes: <root>/.scout/recipes/*.toml (overrides built-ins if same name)
    let ws_dir = scout_store::resolve_store_dir(root).join("recipes");
    load_dir_recipes(&ws_dir, &mut recipes_map);

    // 4. Configured recipe directories from scout.toml: [recipes] dirs = [...]
    let config = scout_core::ScoutConfig::load(root);
    for dir_str in &config.recipes.dirs {
        let dir = Path::new(dir_str);
        let effective_dir = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            root.join(dir)
        };
        load_dir_recipes(&effective_dir, &mut recipes_map);
    }

    recipes_map.into_values().collect()
}

pub fn load_builtin_recipes() -> Vec<Recipe> {
    let raw_recipes = [
        include_str!("../recipes/explore.toml"),
        include_str!("../recipes/find.toml"),
        include_str!("../recipes/impact.toml"),
        include_str!("../recipes/diagnose-build.toml"),
        include_str!("../recipes/diagnose-tests.toml"),
        include_str!("../recipes/git-review.toml"),
        include_str!("../recipes/research.toml"),
        include_str!("../recipes/onboard.toml"),
    ];

    let mut out = Vec::new();
    for raw in raw_recipes {
        if let Ok(recipe) = toml::from_str::<Recipe>(raw) {
            out.push(recipe);
        }
    }
    out
}

fn load_dir_recipes(dir: &Path, map: &mut HashMap<String, Recipe>) {
    if !dir.exists() {
        return;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "toml") {
                if let Ok(content) = fs::read_to_string(&path) {
                    if let Ok(recipe) = toml::from_str::<Recipe>(&content) {
                        map.insert(recipe.name.clone(), recipe);
                    }
                }
            }
        }
    }
}
