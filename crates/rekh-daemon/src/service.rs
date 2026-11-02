use anyhow::Result;
use scout_code::{ExpandedContent, RepoMap};
use scout_core::Brief;
use scout_index::RefreshStats;
use scout_search::SearchResult;

pub trait EngineService: Send + Sync {
    fn search(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
    ) -> Result<SearchResult> {
        self.search_scoped(query, limit, budget, regex, None)
    }
    fn search_scoped(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
        scope: Option<&str>,
    ) -> Result<SearchResult>;
    fn search_filtered(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
        scope: Option<&str>,
        _file_filter: Option<&std::collections::HashSet<std::path::PathBuf>>,
    ) -> Result<SearchResult> {
        self.search_scoped(query, limit, budget, regex, scope)
    }
    fn map(&self, budget: usize, focus: Option<&str>) -> Result<RepoMap> {
        self.map_scoped(budget, focus, false, None)
    }
    fn map_with_contracts(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
    ) -> Result<RepoMap> {
        self.map_scoped(budget, focus, contracts, None)
    }
    fn map_scoped(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
    ) -> Result<RepoMap>;
    fn expand(
        &self,
        target: &str,
        lines: Option<&str>,
        grep: Option<&str>,
    ) -> Result<ExpandedContent>;
    fn brief(&self, task: &str, budget: usize, run_cmd: Option<&str>) -> Result<Brief>;
    fn refresh(&self) -> Result<RefreshStats>;
    fn ping(&self) -> Result<bool>;
}
