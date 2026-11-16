//! Tool profiles for Rekh MCP server.

use anyhow::{anyhow, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Core,
    Debug,
    Refactor,
    Full,
}

pub fn parse(name: &str) -> Result<Profile> {
    match name.to_ascii_lowercase().as_str() {
        "core" => Ok(Profile::Core),
        "debug" => Ok(Profile::Debug),
        "refactor" => Ok(Profile::Refactor),
        "full" => Ok(Profile::Full),
        _ => Err(anyhow!(
            "unknown profile '{}'. Valid profiles are: core, debug, refactor, full",
            name
        )),
    }
}

pub fn tools(profile: Profile) -> Vec<&'static str> {
    match profile {
        Profile::Core => vec![
            "rekh_brief",
            "rekh_search",
            "rekh_read",
            "rekh_outline",
            "rekh_expand",
            "rekh_run",
            "rekh_edit",
            "rekh_changes",
            "rekh_audit_work",
            "rekh_tools",
            "rekh_call",
        ],
        Profile::Debug => vec![
            "rekh_brief",
            "rekh_search",
            "rekh_read",
            "rekh_outline",
            "rekh_expand",
            "rekh_run",
            "rekh_edit",
            "rekh_changes",
            "rekh_audit_work",
            "rekh_tools",
            "rekh_call",
            "rekh_heal",
            "rekh_localize",
            "rekh_trace",
            "rekh_bisect",
            "rekh_slice",
            "rekh_history",
            "rekh_handoff",
        ],
        Profile::Refactor => vec![
            "rekh_brief",
            "rekh_search",
            "rekh_read",
            "rekh_outline",
            "rekh_expand",
            "rekh_run",
            "rekh_edit",
            "rekh_changes",
            "rekh_audit_work",
            "rekh_tools",
            "rekh_call",
            "rekh_morph",
            "rekh_impact",
            "rekh_tx",
            "rekh_merge",
            "rekh_mimic",
            "rekh_patch",
        ],
        Profile::Full => crate::McpServer::all_tools()
            .into_iter()
            .filter_map(|t| {
                t.get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| Box::leak(s.to_string().into_boxed_str()) as &'static str)
            })
            .collect(),
    }
}
