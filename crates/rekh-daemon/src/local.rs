use crate::service::EngineService;
use anyhow::Result;
use rekh_brief::{assemble, run_section, workspace_section};
use rekh_code::{expand_target, index_code, ExpandedContent, RefGraph, RepoMap};
use rekh_core::Brief;
use rekh_index::{Index, RefreshStats};
use rekh_search::{LexicalIndex, SearchResult};
use rekh_shell::{execute, ExecOptions};
use rekh_store::Store;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct LocalEngineService {
    root: PathBuf,
}

impl LocalEngineService {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl EngineService for LocalEngineService {
    fn search_scoped(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
        scope: Option<&str>,
    ) -> Result<SearchResult> {
        rekh_search::search_scoped(&self.root, query, limit, budget, regex, scope)
    }

    fn search_filtered(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
        scope: Option<&str>,
        file_filter: Option<&std::collections::HashSet<std::path::PathBuf>>,
    ) -> Result<SearchResult> {
        rekh_search::search_filtered(&self.root, query, limit, budget, regex, scope, file_filter)
    }

    fn map_scoped(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
    ) -> Result<RepoMap> {
        self.map_with_workspace(budget, focus, contracts, scope, None)
    }

    fn map_with_workspace(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
        workspace_path: Option<&str>,
    ) -> Result<RepoMap> {
        let store = Store::open(&self.root)?;
        let graph = RefGraph::build(store.conn())?;
        let ws = workspace_path.map(Path::new);
        let target_root = match ws {
            Some(p) if p.exists() => p,
            _ => &self.root,
        };
        rekh_code::build_repo_map_scoped(
            store.conn(),
            &graph,
            budget,
            &rekh_code::MapOptions {
                focus,
                churn: None,
                contracts,
                root: Some(target_root),
                scope,
                workspace_path: ws,
            },
        )
    }

    fn expand(
        &self,
        target: &str,
        lines: Option<&str>,
        grep: Option<&str>,
    ) -> Result<ExpandedContent> {
        let store = Store::open(&self.root)?;
        let _ = store.record_handle_expand(target);
        expand_target(&self.root, &store, target, lines, grep)
    }

    fn brief(&self, task: &str, budget: usize, run_cmd: Option<&str>) -> Result<Brief> {
        self.brief_with_workspace(task, budget, run_cmd, None)
    }

    fn brief_with_workspace(
        &self,
        task: &str,
        budget: usize,
        run_cmd: Option<&str>,
        workspace_path: Option<&str>,
    ) -> Result<Brief> {
        let started = Instant::now();
        let store = Store::open(&self.root)?;
        let mut sections = Vec::new();
        let mut raw = 0;

        let ws = workspace_path.map(Path::new);
        let target_root = match ws {
            Some(p) if p.exists() => p,
            _ => &self.root,
        };

        let ws_sec = workspace_section(target_root);
        sections.push(ws_sec);

        if let Some(cmd) = run_cmd {
            let opts = ExecOptions {
                cwd: target_root.to_path_buf(),
                timeout: Duration::from_secs(600),
                use_cache: true,
                allow_unsafe: false,
                excerpt_budget: 1000,
            };
            let report = execute(Some(&store), cmd, &opts)?;
            raw += report.raw_tokens;
            sections.push(run_section(&report));
        }

        let elapsed = started.elapsed().as_millis() as u64;
        Ok(assemble(task, sections, raw, budget, elapsed))
    }

    fn refresh(&self) -> Result<RefreshStats> {
        self.refresh_with_workspace(None)
    }

    fn refresh_with_workspace(&self, workspace_path: Option<&str>) -> Result<RefreshStats> {
        let ws = workspace_path.map(Path::new);
        match ws {
            Some(p) if p != self.root && p.exists() => {
                let start = Instant::now();
                let overlay = rekh_code::scan_worktree_overlay(p)?;
                let store = Store::open(&self.root)?;
                let total_base: usize = store
                    .conn()
                    .query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0) as usize;
                let added = overlay.modified_or_added.len();
                let removed = overlay.deleted.len();
                let net_files = total_base + added - removed.min(total_base);
                Ok(RefreshStats {
                    added,
                    changed: added,
                    removed,
                    ms: start.elapsed().as_millis() as u64,
                    incomplete: false,
                    indexed_files: net_files,
                    total_files: net_files,
                })
            }
            _ => {
                let index = Index::open(&self.root)?;
                let stats = index.refresh()?;
                let store = Store::open(&self.root)?;

                let needs_code = stats.added > 0
                    || stats.changed > 0
                    || stats.removed > 0
                    || {
                        let count: i64 = store
                            .conn()
                            .query_row("SELECT count(*) FROM symbols", [], |r| r.get(0))
                            .unwrap_or(0);
                        count == 0 && stats.total_files > 0
                    }
                    || (stats.total_files > 0 && LexicalIndex::tokenizer_stale(&self.root));

                if needs_code {
                    index_code(&store, &self.root)?;
                    let lex = LexicalIndex::open_or_create(&self.root)?;
                    lex.build_index(&store, &self.root)?;
                }
                Ok(stats)
            }
        }
    }

    fn ping(&self) -> Result<bool> {
        Ok(true)
    }
}
