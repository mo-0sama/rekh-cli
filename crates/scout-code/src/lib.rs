//! Code intelligence for Scout: tree-sitter symbols, references, skeletons, and reference graph.

pub mod contracts;
pub mod expand;
pub mod folding;
pub mod graph;
pub mod impact;
pub mod map;
pub mod merge;
pub mod patch;
pub mod scc;
pub mod skeleton;
pub mod slice;
pub mod subproject;
pub mod symbols;
pub mod typeshape;

pub use contracts::{extract_contracts, extract_contracts_file, FunctionContract};
pub use expand::{expand_target, select_lines, ExpandedContent};
pub use folding::{
    elastic_fold, elastic_fold_file, elastic_fold_file_with_store, elastic_fold_with_store,
    FoldedScopeResult,
};
pub use graph::RefGraph;
pub use impact::{
    analyze_impact, build_impact_test_command, format_impact_markdown, DependentItem, ImpactReport,
    ImpactTarget,
};
pub use map::{
    build_repo_map, build_repo_map_full, build_repo_map_scoped, build_repo_map_with_churn,
    build_repo_map_with_contracts, compute_git_churn_weights, get_or_compute_churn_weights_conn,
    pagerank, RepoMap,
};
pub use merge::{
    can_ast_merge, merge_3way_files, merge_branches, merge_conflicted_file,
    resolve_conflicts_in_text, MergeReport,
};
pub use patch::{
    apply_and_validate_patch, validate_ast, validate_ast_diff, PatchApplyReport, PatchValidationResult,
};
pub use scc::{analyze_scc, SccReport};
pub use skeleton::skeleton;
pub use slice::{
    attach_caller_slices, backward_slice, backward_slice_file, forward_slice, forward_slice_file,
    CallerSlice, SliceResult,
};
pub use subproject::{detect_subprojects, matches_scope, resolve_scope, SubProject};
pub use symbols::{extract_symbols, FileAnalysis, Reference, Symbol};
pub use typeshape::{
    build_type_shapes_section, extract_candidate_types, extract_resolved_symbols_from_sections,
    format_type_shapes_section, resolve_type_shapes, resolve_type_shapes_for_symbols, TypeShape,
};

use anyhow::Result;
use rayon::prelude::*;
use rusqlite::params;
use scout_core::Lang;
use scout_store::Store;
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

pub fn get_language(lang: Lang) -> Option<Language> {
    match lang {
        Lang::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        Lang::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        Lang::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        Lang::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        Lang::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        Lang::Python => Some(tree_sitter_python::LANGUAGE.into()),
        Lang::Go => Some(tree_sitter_go::LANGUAGE.into()),
        _ => None,
    }
}

pub fn get_query(lang: Lang) -> Option<&'static Query> {
    match lang {
        Lang::Rust => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::Rust).unwrap(), RUST_QUERY).unwrap()))
        }
        Lang::CSharp => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::CSharp).unwrap(), CSHARP_QUERY).unwrap()))
        }
        Lang::TypeScript => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::TypeScript).unwrap(), TYPESCRIPT_QUERY).unwrap()))
        }
        Lang::Tsx => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::Tsx).unwrap(), TYPESCRIPT_QUERY).unwrap()))
        }
        Lang::JavaScript => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::JavaScript).unwrap(), JAVASCRIPT_QUERY).unwrap()))
        }
        Lang::Python => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::Python).unwrap(), PYTHON_QUERY).unwrap()))
        }
        Lang::Go => {
            static Q: OnceLock<Query> = OnceLock::new();
            Some(Q.get_or_init(|| Query::new(&get_language(Lang::Go).unwrap(), GO_QUERY).unwrap()))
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
        let mut ins_ref = conn.prepare("INSERT INTO refs (path, name, line) VALUES (?1, ?2, ?3)")?;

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
