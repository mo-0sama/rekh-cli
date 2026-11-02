use scout_code::index_code;
use scout_core::Provenance;
use scout_index::Index;
use scout_search::{search_scoped, LexicalIndex};
use scout_store::Store;
use std::fs;
use tempfile::tempdir;

#[test]
fn test_multiroot_scoped_search() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // 1. services/auth (Rust)
    let auth_dir = root.join("services/auth/src");
    fs::create_dir_all(&auth_dir).unwrap();
    fs::write(
        root.join("services/auth/Cargo.toml"),
        "[package]\nname = \"auth-service\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        auth_dir.join("auth.rs"),
        "pub fn authenticate_token(token: &str) -> bool {\n    !token.is_empty()\n}\n",
    )
    .unwrap();

    // 2. web (Node/TS)
    let web_dir = root.join("web/src");
    fs::create_dir_all(&web_dir).unwrap();
    fs::write(
        root.join("web/package.json"),
        r#"{"name": "frontend-web", "version": "1.0.0"}"#,
    )
    .unwrap();
    fs::write(
        web_dir.join("auth.ts"),
        "export function authenticate_session(cookie: string): boolean {\n    return cookie.length > 0;\n}\n",
    )
    .unwrap();

    // Index all files in the single store
    let idx = Index::open(root).unwrap();
    idx.refresh().unwrap();

    let store = Store::open(root).unwrap();
    index_code(&store, root).unwrap();

    let lex = LexicalIndex::open_or_create(root).unwrap();
    lex.build_index(&store, root).unwrap();

    // 1. Search scoped to auth-service
    let res_auth =
        search_scoped(root, "authenticate", 10, 2000, false, Some("auth-service")).unwrap();
    assert!(!res_auth.items.is_empty(), "expected hits in auth-service");
    for item in &res_auth.items {
        if let Some(Provenance::File { path, .. }) = &item.source {
            assert!(
                path.starts_with("services/auth"),
                "hit path {} must start with services/auth",
                path
            );
        }
    }

    // 2. Search scoped to frontend-web
    let res_web =
        search_scoped(root, "authenticate", 10, 2000, false, Some("frontend-web")).unwrap();
    assert!(!res_web.items.is_empty(), "expected hits in frontend-web");
    for item in &res_web.items {
        if let Some(Provenance::File { path, .. }) = &item.source {
            assert!(
                path.starts_with("web"),
                "hit path {} must start with web",
                path
            );
        }
    }
}

#[test]
fn test_conceptual_synonym_search() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // File only contains "login" and "credential", NEVER mentions "auth"
    let src_dir = root.join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("session.rs"),
        "pub struct SessionManager;\nimpl SessionManager {\n    pub fn login_with_credential(token: &str) -> bool {\n        !token.is_empty()\n    }\n}\n",
    )
    .unwrap();

    let idx = Index::open(root).unwrap();
    idx.refresh().unwrap();

    let store = Store::open(root).unwrap();
    index_code(&store, root).unwrap();

    let lex = LexicalIndex::open_or_create(root).unwrap();
    lex.build_index(&store, root).unwrap();

    // Conceptual query "auth": expands with "login", "token", "credential"
    let res = scout_search::search(root, "auth", 10, 2000, false).unwrap();
    assert!(
        !res.items.is_empty(),
        "conceptual query 'auth' must retrieve session.rs via synonym expansion"
    );
    assert!(
        res.items[0].text.contains("login_with_credential")
            || res.items[0].text.contains("SessionManager")
    );
}
