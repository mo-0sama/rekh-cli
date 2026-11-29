//! Code intelligence for Rekh: tree-sitter symbols, references, skeletons, and reference graph.

pub mod anti_cheat;
pub mod bridge;
pub mod cluster_map;
pub mod confidence_graph;
pub mod contracts;
pub mod dead;
pub mod dep_inspect;
pub mod diff;
pub mod dupes;
pub mod expand;
pub mod folding;
pub mod graph;
pub mod history;
pub mod impact;
pub mod louvain;
#[cfg(feature = "lsp")]
pub mod lsp;
pub mod map;
pub mod merge;
pub mod mimic;
pub mod mock_gen;
pub mod morph;
pub mod mutator;
pub mod outline;
pub mod patch;
pub mod perf_check;
pub mod scc;
pub mod semver;
pub mod skeleton;
pub mod slice;
pub mod spectrum;
pub mod subproject;
pub mod symbol_edit;
pub mod symbols;
pub mod test_gen;
pub mod tokens;
pub mod trace_instrument;
pub mod type_closure;
pub mod typeshape;
pub mod unused;

pub use bridge::{
    diff_dto_schemas, extract_backend_routes, extract_frontend_consumers, normalize_route_pattern,
    scan_and_sync_polyglot_bridges, BackendRoute, BridgeAnalysisReport, DtoDiffWarning, DtoField,
    DtoSchema, FrontendConsumer,
};
pub use contracts::{
    extract_contracts, extract_contracts_file, extract_symbolic_contracts,
    extract_symbolic_contracts_file, synthesize_symbolic_contract,
    synthesize_symbolic_contract_from_node, FunctionContract, GuardClause, GuardKind,
    PanicCondition, PanicKind, SideEffect, SymbolicContract,
};
pub use dead::{clean_dead_code, scan_dead_code, DeadCodeReport, DeadDependency, DeadSymbol};
pub use diff::{
    compute_symbol_diff, compute_symbol_diff_with, diff_content_by_symbols, diff_sections,
    DiffSummary, MovedSymbol, SymbolDiffItem,
};
pub use dupes::{find_duplicates, DupeGroup, DupeLocation, DupesReport};
pub use expand::{expand_target, select_lines, ExpandedContent};
pub use folding::{
    elastic_fold, elastic_fold_file, elastic_fold_file_with_store, elastic_fold_with_store,
    fold_ancestral_spine, fold_ancestral_spine_with_store, FoldedScopeResult, FoldedView,
};
pub use graph::RefGraph;
pub use history::{history_sections, symbol_history, HistoryEntry, HistoryReport};
pub use impact::{
    analyze_impact, analyze_impact_precise, build_impact_test_command, format_impact_markdown,
    DependentItem, ImpactReport, ImpactTarget,
};
pub use map::{
    build_repo_map, build_repo_map_full, build_repo_map_scoped, build_repo_map_with_churn,
    build_repo_map_with_contracts, compute_git_churn_weights, get_or_compute_churn_weights_conn,
    pagerank, scan_worktree_overlay, MapOptions, RepoMap, WorktreeOverlay,
};
pub use merge::{
    can_ast_merge, merge_3way_files, merge_branches, merge_conflicted_file,
    resolve_conflicts_in_text, MergeReport,
};
pub use mimic::{clone_pattern, MimicFillStub, MimicResult};
pub use mock_gen::{generate_fake, MockGenResult, MockedMethod};
pub use morph::{
    add_parameter, apply_edits, extract_function, remove_parameter, run_morph, ExtractResult,
    ExtractedParam, MorphResult, TextEdit,
};
pub use outline::{
    outline_dir, outline_file, outline_target, OutlineDirResult, OutlineFileResult, OutlineResult,
};
pub use patch::{
    apply_and_validate_patch, validate_ast, validate_ast_diff, PatchApplyReport,
    PatchValidationResult,
};
pub use perf_check::{
    check_code, check_file, check_workspace, PerfFinding, PerfReport, PerfRule, PerfSeverity,
};
pub use scc::{analyze_scc, SccReport};
pub use semver::{
    check_semver, BreakingChange, BreakingKind, CompatibleChange, SemVerLevel, SemVerReport,
};
pub use skeleton::skeleton;
pub use slice::{
    attach_caller_slices, backward_slice, backward_slice_file, forward_slice, forward_slice_file,
    CallerSlice, SliceResult,
};
pub use subproject::{detect_subprojects, matches_scope, resolve_scope, SubProject};
pub use symbol_edit::{
    leading_trivia_start, plan_symbol_edit, EditOp, SymbolEditPlan, SymbolEditRequest,
};
pub use symbols::{extract_symbols, FileAnalysis, Reference, Symbol};
pub use test_gen::{generate_tests, BoundaryCase, TestGenResult};
pub use tokens::leaf_tokens;
pub use type_closure::{
    build_type_shapes_section, compute_type_shape_closure, extract_signature_types,
    extract_type_closure, strip_type_body, TypeClosureReport, TypeSkeleton,
};
pub use typeshape::{extract_candidate_types, extract_resolved_symbols_from_sections};
pub use unused::{find_unused_symbols, UnusedReport, UnusedSymbol};

use anyhow::Result;
use rayon::prelude::*;
use rekh_core::Lang;
use rekh_store::Store;
use rusqlite::params;
use std::collections::HashSet;
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;
use tree_sitter::{Language, Query};

pub const RUST_QUERY: &str = include_str!("../queries/rust.scm");
pub const CSHARP_QUERY: &str = include_str!("../queries/csharp.scm");
pub const TYPESCRIPT_QUERY: &str = include_str!("../queries/typescript.scm");
pub const JAVASCRIPT_QUERY: &str = include_str!("../queries/javascript.scm");
pub const PYTHON_QUERY: &str = include_str!("../queries/python.scm");
pub const GO_QUERY: &str = include_str!("../queries/go.scm");
pub const JAVA_QUERY: &str = include_str!("../queries/java.scm");
pub const C_QUERY: &str = include_str!("../queries/c.scm");
#[cfg(feature = "kotlin")]
pub const KOTLIN_QUERY: &str = include_str!("../queries/kotlin.scm");
pub const RUBY_QUERY: &str = include_str!("../queries/ruby.scm");
pub const PHP_QUERY: &str = include_str!("../queries/php.scm");
#[cfg(feature = "cpp")]
pub const CPP_QUERY: &str = include_str!("../queries/cpp.scm");

pub fn get_language(lang: Lang) -> Option<Language> {
    match lang {
        Lang::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        Lang::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        Lang::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        Lang::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        Lang::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        Lang::Python => Some(tree_sitter_python::LANGUAGE.into()),
        Lang::Go => Some(tree_sitter_go::LANGUAGE.into()),
        Lang::Java => Some(tree_sitter_java::LANGUAGE.into()),
        Lang::C => Some(tree_sitter_c::LANGUAGE.into()),
        #[cfg(feature = "kotlin")]
        Lang::Kotlin => Some(tree_sitter_kotlin_ng::LANGUAGE.into()),
        Lang::Ruby => Some(tree_sitter_ruby::LANGUAGE.into()),
        Lang::Php => Some(tree_sitter_php::LANGUAGE_PHP.into()),
        #[cfg(feature = "cpp")]
        Lang::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
        _ => None,
    }
}

/// Name node of a declaration: its `name` field or, for C/C++ functions, the identifier at the
/// bottom of the `declarator` chain (`function_definition > function_declarator > identifier`).
pub(crate) fn declared_name_node(node: tree_sitter::Node) -> Option<tree_sitter::Node> {
    if let Some(n) = node.child_by_field_name("name") {
        return Some(n);
    }
    let is_name = |k: &str| {
        matches!(
            k,
            "identifier"
                | "field_identifier"
                | "qualified_identifier"
                | "destructor_name"
                | "operator_name"
                | "type_identifier"
        )
    };
    let mut cur = node.child_by_field_name("declarator")?;
    loop {
        if is_name(cur.kind()) {
            return Some(cur);
        }
        // `reference_declarator` has no `declarator` field, so fall back to its named children.
        let mut walk = cur.walk();
        let next = cur.child_by_field_name("declarator").or_else(|| {
            cur.named_children(&mut walk)
                .find(|c| is_name(c.kind()) || c.kind().ends_with("declarator"))
        })?;
        cur = next;
    }
}

/// Function-like node kinds for the languages that share the generic matchers in
/// `skeleton`, `contracts` and `outline`.
pub(crate) fn extra_function_kinds(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Java => &["method_declaration", "constructor_declaration"],
        Lang::C | Lang::Cpp => &["function_definition"],
        Lang::Kotlin => &["function_declaration"],
        Lang::Ruby => &["method", "singleton_method"],
        Lang::Php => &["function_definition", "method_declaration"],
        _ => &[],
    }
}

/// Body child kinds to fall back on when a function node has no `body` field.
pub(crate) fn extra_body_kinds(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Java => &["block"],
        Lang::C | Lang::Cpp | Lang::Php => &["compound_statement"],
        Lang::Kotlin => &["function_body"],
        Lang::Ruby => &["body_statement"],
        _ => &[],
    }
}

pub fn supported_languages() -> Vec<&'static str> {
    let mut langs = vec![
        "rust",
        "csharp",
        "typescript",
        "tsx",
        "javascript",
        "python",
        "go",
        "java",
        "c",
        "ruby",
        "php",
    ];
    if cfg!(feature = "cpp") {
        langs.push("cpp");
    }
    if cfg!(feature = "kotlin") {
        langs.push("kotlin");
    }
    langs
}

pub fn get_query(lang: Lang) -> Option<&'static Query> {
    match lang {
        Lang::Rust => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Rust).unwrap(), RUST_QUERY).unwrap()
            }))
        }
        Lang::CSharp => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::CSharp).unwrap(), CSHARP_QUERY).unwrap()
            }))
        }
        Lang::TypeScript => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::TypeScript).unwrap(), TYPESCRIPT_QUERY).unwrap()
            }))
        }
        Lang::Tsx => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Tsx).unwrap(), TYPESCRIPT_QUERY).unwrap()
            }))
        }
        Lang::JavaScript => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::JavaScript).unwrap(), JAVASCRIPT_QUERY).unwrap()
            }))
        }
        Lang::Python => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Python).unwrap(), PYTHON_QUERY).unwrap()
            }))
        }
        Lang::Go => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::Go).unwrap(), GO_QUERY).unwrap()))
        }
        Lang::Java => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Java).unwrap(), JAVA_QUERY).unwrap()
            }))
        }
        Lang::C => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::C).unwrap(), C_QUERY).unwrap()))
        }
        #[cfg(feature = "kotlin")]
        Lang::Kotlin => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Kotlin).unwrap(), KOTLIN_QUERY).unwrap()
            }))
        }
        Lang::Ruby => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| {
                Query::new(&get_language(Lang::Ruby).unwrap(), RUBY_QUERY).unwrap()
            }))
        }
        Lang::Php => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(
                Q.get_or_init(|| Query::new(&get_language(Lang::Php).unwrap(), PHP_QUERY).unwrap()),
            )
        }
        #[cfg(feature = "cpp")]
        Lang::Cpp => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(
                Q.get_or_init(|| Query::new(&get_language(Lang::Cpp).unwrap(), CPP_QUERY).unwrap()),
            )
        }
        _ => None,
    }
}

/// Index or re-index code symbols and references for all tracked files.
pub fn index_code(store: &Store, root: &Path) -> Result<usize> {
    let conn = store.conn();

    // 1. Get all indexed files from DB
    let mut files_to_process = Vec::new();
    let mut known_paths = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT path, lang FROM files")?;
        let rows = stmt.query_map([], |r| {
            let path: String = r.get(0)?;
            let lang_str: String = r.get(1)?;
            let lang = Lang::from_str(&lang_str).unwrap_or(Lang::Other);
            Ok((path, lang))
        })?;
        for r in rows {
            let (path, lang) = r?;
            known_paths.insert(path.clone());
            if get_language(lang).is_some() {
                files_to_process.push((path, lang));
            }
        }
    }

    // 2. Remove symbols and refs for files no longer in `files`
    let mut orphaned_paths = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT DISTINCT path FROM symbols")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            let path = r?;
            if !known_paths.contains(&path) {
                orphaned_paths.push(path);
            }
        }
    }

    let mut total_indexed = 0;
    conn.execute_batch("BEGIN TRANSACTION")?;
    {
        let mut del_sym = conn.prepare("DELETE FROM symbols WHERE path = ?1")?;
        let mut del_ref = conn.prepare("DELETE FROM refs WHERE path = ?1")?;
        for p in &orphaned_paths {
            del_sym.execute(params![p])?;
            del_ref.execute(params![p])?;
        }

        let mut ins_sym = conn.prepare(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature, parent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut ins_ref =
            conn.prepare("INSERT INTO refs (path, name, line) VALUES (?1, ?2, ?3)")?;

        // Parallel per-file Tree-sitter parsing & edge extraction using rayon
        let analyses: Vec<(String, Result<FileAnalysis>)> = files_to_process
            .into_par_iter()
            .filter_map(|(rel_path, lang)| {
                let full_path = root.join(&rel_path);
                let content = std::fs::read_to_string(&full_path).ok()?;
                let res = extract_symbols(&rel_path, &content, lang);
                Some((rel_path, res))
            })
            .collect();

        for (rel_path, analysis_res) in analyses {
            let analysis = analysis_res?;

            del_sym.execute(params![rel_path])?;
            del_ref.execute(params![rel_path])?;

            for s in analysis.symbols {
                ins_sym.execute(params![
                    s.path,
                    s.name,
                    s.kind,
                    s.line_start,
                    s.line_end,
                    s.signature,
                    s.parent,
                ])?;
                total_indexed += 1;
            }

            for rf in analysis.refs {
                ins_ref.execute(params![rf.path, rf.name, rf.line])?;
            }
        }
    }
    conn.execute_batch("COMMIT")?;

    Ok(total_indexed)
}
