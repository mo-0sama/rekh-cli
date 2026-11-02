use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoutConfig {
    #[serde(default)]
    pub budgets: HashMap<String, usize>,
    #[serde(default)]
    pub recipes: RecipesConfig,
    #[serde(default)]
    pub index: IndexConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipesConfig {
    #[serde(default)]
    pub dirs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexConfig {
    #[serde(default)]
    pub ignore: Vec<String>,
}

impl ScoutConfig {
    pub fn load(workspace_root: &Path) -> Self {
        let rekh = workspace_root.join("rekh.toml");
        let path = if rekh.is_file() {
            rekh
        } else {
            workspace_root.join("scout.toml")
        };
        if path.is_file() {
            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(cfg) = toml::from_str::<ScoutConfig>(&content) {
                    return cfg;
                }
            }
        }
        Self::default()
    }
}

/// Resolves a configuration budget following the precedence order:
/// 1. CLI flag (highest priority)
/// 2. Environment variable (SCOUT_BUDGET_<CMD> then SCOUT_BUDGET)
/// 3. scout.toml ([budgets] <cmd>)
/// 4. Built-in default (lowest priority)
pub fn resolve_budget(
    cli_val: Option<usize>,
    cmd_name: &str,
    config: &ScoutConfig,
    builtin_default: usize,
) -> usize {
    if let Some(val) = cli_val {
        return val;
    }

    let cmd_env = format!(
        "SCOUT_BUDGET_{}",
        cmd_name.to_ascii_uppercase().replace('-', "_")
    );
    if let Ok(val_str) = std::env::var(&cmd_env) {
        if let Ok(val) = val_str.parse::<usize>() {
            return val;
        }
    }

    if let Ok(val_str) = crate::paths::env_var("SCOUT_BUDGET") {
        if let Ok(val) = val_str.parse::<usize>() {
            return val;
        }
    }

    if let Some(&val) = config.budgets.get(cmd_name) {
        return val;
    }

    builtin_default
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_precedence_order() {
        let mut config = ScoutConfig::default();
        config.budgets.insert("run".into(), 650);

        // 1. Built-in default when nothing else set
        assert_eq!(resolve_budget(None, "other", &config, 800), 800);

        // 2. scout.toml wins over built-in default
        assert_eq!(resolve_budget(None, "run", &config, 800), 650);

        // 3. Env var wins over scout.toml
        std::env::set_var("SCOUT_BUDGET_RUN", "720");
        assert_eq!(resolve_budget(None, "run", &config, 800), 720);

        // 4. CLI flag wins over everything
        assert_eq!(resolve_budget(Some(500), "run", &config, 800), 500);

        std::env::remove_var("SCOUT_BUDGET_RUN");
    }
}
