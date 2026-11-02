pub mod crawler;
pub mod extract;
pub mod fetch;
pub mod provider;
pub mod reduce;

pub use crawler::{crawl_docs, CrawlPage};
pub use extract::{extract_markdown, ExtractedPage};
pub use fetch::WebFetcher;
pub use provider::{default_provider, Hit, SearchProvider};
pub use reduce::reduce_markdown;

use anyhow::Result;
use scout_store::Store;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebFetchResult {
    pub url: String,
    pub title: String,
    pub main_heading: Option<String>,
    pub first_paragraph: Option<String>,
    pub markdown: String,
    pub raw_token_count: usize,
    pub reduced_token_count: usize,
    pub blob_handle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchResult {
    pub query: String,
    pub hits: Vec<Hit>,
    pub pages: Vec<WebFetchResult>,
}

/// Fetch a web page, extract its clean content, and reduce with TextRank/BM25 to fit token budget.
pub fn fetch_and_extract(
    url: &str,
    query: Option<&str>,
    budget: usize,
    store: Option<&Store>,
) -> Result<WebFetchResult> {
    let fetcher = WebFetcher::new();
    let html = fetcher.fetch(url, store)?;
    let extracted = extract_markdown(&html)?;

    let reduced = reduce_markdown(&extracted.markdown, query, budget);
    let reduced_tokens = scout_pack::tokens::count(&reduced);

    let blob_handle = if let Some(s) = store {
        let handle = s.put("web_markdown", url, extracted.markdown.as_bytes())?;
        Some(handle)
    } else {
        None
    };

    Ok(WebFetchResult {
        url: url.to_string(),
        title: extracted.title,
        main_heading: extracted.main_heading,
        first_paragraph: extracted.first_paragraph,
        markdown: reduced,
        raw_token_count: extracted.raw_token_count,
        reduced_token_count: reduced_tokens,
        blob_handle,
    })
}

/// Search using the configured search provider and optionally fetch the top results.
pub fn web_search(
    query: &str,
    fetch_count: usize,
    budget: usize,
    store: Option<&Store>,
) -> Result<WebSearchResult> {
    let provider = default_provider();
    let hits = provider.search(query, fetch_count.max(5))?;

    let mut pages = Vec::new();
    let per_page_budget = if fetch_count > 0 {
        budget / fetch_count
    } else {
        budget
    };

    for hit in hits.iter().take(fetch_count) {
        if let Ok(res) = fetch_and_extract(&hit.url, Some(query), per_page_budget, store) {
            pages.push(res);
        }
    }

    Ok(WebSearchResult {
        query: query.to_string(),
        hits,
        pages,
    })
}
