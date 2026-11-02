use crate::service::EngineService;
use anyhow::Result;
use scout_brief::{assemble, run_section, workspace_section};
use scout_code::{expand_target, index_code, ExpandedContent, RefGraph, RepoMap};
use scout_core::Brief;
use scout_index::{Index, RefreshStats};
use scout_search::{LexicalIndex, SearchResult};
use scout_shell::{execute, ExecOptions};
use scout_store::Store;
use std::path::PathBuf;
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
        scout_search::search_scoped(&self.root, query, limit, budget, regex, scope)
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
        scout_search::search_filtered(&self.root, query, limit, budget, regex, scope, file_filter)
    }

    fn map_scoped(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
    ) -> Result<RepoMap> {
        let store = Store::open(&self.root)?;
        let graph = RefGraph::build(store.conn())?;
        scout_code::build_repo_map_scoped(
            store.conn(),
            &graph,
            budget,
            &scout_code::MapOptions {
                focus,
                churn: None,
                contracts,
                root: Some(&self.root),
                scope,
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
        let started = Instant::now();
        let store = Store::open(&self.root)?;
        let mut sections = Vec::new();
        let mut raw = 0;

        let ws = workspace_section(&self.root);
        sections.push(ws);

        if let Some(cmd) = run_cmd {
            let opts = ExecOptions {
                cwd: self.root.clone(),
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

    fn ping(&self) -> Result<bool> {
        Ok(true)
    }
}
