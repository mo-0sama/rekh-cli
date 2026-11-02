//! Static code-synonym expansion dictionary for conceptual search without heavy models.
//!
//! Provides zero-latency query expansion for common software engineering concepts
//! across authentication, data persistence, routing, configuration, errors, and CRUD.

pub static CODE_SYNONYMS: &[(&[&str], &[&str])] = &[
    // Authentication / authorization / identity
    (
        &["auth", "authentication"],
        &[
            "login",
            "session",
            "token",
            "credential",
            "jwt",
            "oauth",
            "identity",
            "bearer",
        ],
    ),
    (
        &["login", "signin", "sign_in"],
        &["auth", "session", "credential", "token", "authenticate"],
    ),
    (
        &["logout", "signout", "sign_out"],
        &["disconnect", "unauthenticate", "revoke"],
    ),
    (
        &["permission", "permissions"],
        &[
            "role",
            "privilege",
            "scope",
            "access",
            "policy",
            "grant",
            "rbac",
            "allow",
        ],
    ),
    (
        &["user", "users"],
        &[
            "account",
            "member",
            "profile",
            "identity",
            "actor",
            "principal",
        ],
    ),
    // Storage / persistence / databases
    (
        &["repo", "repository"],
        &[
            "store",
            "storage",
            "database",
            "db",
            "dao",
            "table",
            "collection",
            "persistence",
        ],
    ),
    (
        &["store", "storage"],
        &[
            "repo",
            "repository",
            "database",
            "db",
            "dao",
            "cache",
            "persistence",
        ],
    ),
    (
        &["db", "database"],
        &[
            "store", "repo", "sql", "sqlite", "postgres", "mysql", "mongo", "dao",
        ],
    ),
    (
        &["cache", "caching"],
        &[
            "memo", "buffer", "pool", "temp", "store", "lru", "evict", "ttl",
        ],
    ),
    // Configuration / settings
    (
        &["config", "configuration"],
        &[
            "settings",
            "options",
            "preferences",
            "env",
            "properties",
            "params",
            "setup",
        ],
    ),
    (
        &["settings", "options"],
        &[
            "config",
            "configuration",
            "preferences",
            "properties",
            "params",
        ],
    ),
    // Routing / dispatch / workers
    (
        &["dispatch", "dispatcher"],
        &[
            "route",
            "router",
            "schedule",
            "scheduler",
            "worker",
            "handler",
            "event",
            "queue",
        ],
    ),
    (
        &["route", "router", "routing"],
        &[
            "dispatch",
            "endpoint",
            "path",
            "controller",
            "handler",
            "url",
        ],
    ),
    (
        &["handler", "handlers"],
        &[
            "controller",
            "endpoint",
            "action",
            "callback",
            "listener",
            "processor",
        ],
    ),
    (
        &["queue", "task_queue"],
        &[
            "worker", "job", "message", "channel", "buffer", "dequeue", "enqueue",
        ],
    ),
    // HTTP / Network / API
    (
        &["req", "request"],
        &["query", "call", "payload", "input", "param", "params"],
    ),
    (
        &["res", "resp", "response"],
        &["reply", "result", "output", "payload", "dto"],
    ),
    (
        &["client", "clients"],
        &["api", "sdk", "service", "caller", "agent", "proxy", "http"],
    ),
    (
        &["server", "host"],
        &["listener", "daemon", "backend", "app", "service"],
    ),
    // Error / Diagnostics / Exceptions
    (
        &["err", "error", "errors"],
        &[
            "fault",
            "exception",
            "failure",
            "diagnostic",
            "panic",
            "issue",
            "warn",
            "warning",
        ],
    ),
    (
        &["warn", "warning"],
        &["alert", "notice", "diagnostics", "error"],
    ),
    // CRUD actions / Verbs
    (
        &["fetch", "retrieve"],
        &["get", "read", "load", "query", "pull", "find", "search"],
    ),
    (
        &["create", "construct"],
        &[
            "new",
            "insert",
            "build",
            "make",
            "spawn",
            "init",
            "instantiate",
        ],
    ),
    (
        &["update", "modify"],
        &["patch", "edit", "change", "mutate", "save", "alter"],
    ),
    (
        &["delete", "remove"],
        &["drop", "destroy", "cleanup", "purge", "erase", "clear"],
    ),
    (
        &["send", "publish"],
        &["post", "emit", "broadcast", "notify", "push", "transmit"],
    ),
    (
        &["parse", "decode"],
        &["deserialize", "unmarshal", "read", "tokenize"],
    ),
    (
        &["serialize", "encode"],
        &["marshal", "write", "dump", "stringify", "format"],
    ),
    // Testing / Verification
    (
        &["test", "tests"],
        &[
            "spec", "mock", "stub", "fixture", "assert", "check", "verify",
        ],
    ),
];

/// Lookup synonyms for a normalized query token.
pub fn lookup_synonyms(word: &str) -> Option<&'static [&'static str]> {
    let w_lower = word.to_ascii_lowercase();
    for (triggers, syns) in CODE_SYNONYMS {
        if triggers.iter().any(|t| *t == w_lower) {
            return Some(*syns);
        }
    }
    None
}

/// Expand query string with static code-synonyms for Tantivy BM25 lexical parsing.
/// Original query terms receive a ^3.0 boost over synonym terms.
pub fn expand_query_synonyms(query_str: &str) -> String {
    let trimmed = query_str.trim();
    if trimmed.is_empty()
        || trimmed.contains('"')
        || trimmed.contains(':')
        || trimmed.contains('(')
        || trimmed.contains('^')
    {
        return query_str.to_string();
    }

    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return query_str.to_string();
    }

    let mut expanded_parts = Vec::new();
    let mut any_expanded = false;

    for &w in &words {
        let clean = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if clean.len() < 3 {
            expanded_parts.push(w.to_string());
            continue;
        }

        let clean_lower = clean.to_ascii_lowercase();
        if let Some(syns) = lookup_synonyms(&clean_lower) {
            any_expanded = true;
            let mut group = Vec::new();
            group.push(format!("{clean}^3.0"));
            for s in syns.iter().take(4) {
                if *s != clean_lower {
                    group.push(s.to_string());
                }
            }
            expanded_parts.push(format!("({})", group.join(" ")));
        } else {
            expanded_parts.push(w.to_string());
        }
    }

    if any_expanded {
        expanded_parts.join(" ")
    } else {
        query_str.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_synonyms() {
        let auth_syns = lookup_synonyms("auth").expect("auth must have synonyms");
        assert!(auth_syns.contains(&"login"));
        assert!(auth_syns.contains(&"token"));

        let repo_syns = lookup_synonyms("repo").expect("repo must have synonyms");
        assert!(repo_syns.contains(&"store"));
        assert!(repo_syns.contains(&"database"));

        assert!(lookup_synonyms("unknown_word_xyz").is_none());
    }

    #[test]
    fn test_expand_query_synonyms() {
        // Single term expansion
        let exp_auth = expand_query_synonyms("auth");
        assert!(exp_auth.contains("auth^3.0"));
        assert!(exp_auth.contains("login"));
        assert!(exp_auth.contains("session"));

        // Multi term expansion
        let exp_multi = expand_query_synonyms("auth handler");
        assert!(exp_multi.contains("auth^3.0"));
        assert!(exp_multi.contains("handler^3.0"));
        assert!(exp_multi.contains("controller"));

        // Quoted queries must NOT be expanded
        let quoted = "\"exact phrase\"";
        assert_eq!(expand_query_synonyms(quoted), quoted);

        // Unknown terms must remain unexpanded
        let plain = "calculate_fibonacci";
        assert_eq!(expand_query_synonyms(plain), plain);
    }
}
