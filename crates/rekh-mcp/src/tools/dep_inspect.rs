//! `rekh_dep_inspect` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_dep_inspect",
        "description": "Exact signatures and doc comments of a locked third-party dependency, read from the local package caches at the lockfile's version. Never downloads; never guesses an API.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "package": { "type": "string", "description": "Package name, optionally `package::Symbol`" },
                "symbol": { "type": "string", "description": "Symbol to extract (alternative to `package::Symbol`)" },
                "ecosystem": { "type": "string", "description": "cargo, npm, python or nuget (default: first lockfile with the package)" },
                "cargo_home": { "type": "string", "description": "Cargo cache directory to read instead of $CARGO_HOME / ~/.cargo" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 500 }
            },
            "required": ["package"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_dep_inspect(&self, args: &Value) -> Result<(String, Value)> {
        let spec = args
            .get("package")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing package"))?;
        let (package, spec_symbol) = match spec.split_once("::") {
            Some((p, s)) if !s.is_empty() => (p, Some(s)),
            _ => (spec.trim_end_matches("::"), None),
        };
        let symbol = args.get("symbol").and_then(|v| v.as_str()).or(spec_symbol);
        let eco = args
            .get("ecosystem")
            .and_then(|v| v.as_str())
            .map(|e| {
                scout_code::dep_inspect::Ecosystem::parse(e)
                    .ok_or_else(|| anyhow!("unknown ecosystem `{e}` (cargo, npm, python, nuget)"))
            })
            .transpose()?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(500) as usize;

        let store = Store::open(&self.root)?;
        let mut env = scout_code::dep_inspect::DepEnv::from_env();
        if let Some(home) = args.get("cargo_home").and_then(|v| v.as_str()) {
            env.cargo_home = PathBuf::from(home);
        }
        let mut res =
            scout_code::dep_inspect::dep_inspect(&self.root, &env, &store, eco, package, symbol)?;
        let text = scout_code::dep_inspect::render_dep_inspect(&res, budget);
        res.skeleton = text.clone();
        let json_val = serde_json::to_value(&res)?;
        Ok((text, json_val))
    }
}
