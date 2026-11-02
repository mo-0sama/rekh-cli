use anyhow::Result;
use reqwest::blocking::Client;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

pub trait SearchProvider: Send + Sync {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>>;
}

pub fn default_provider() -> Box<dyn SearchProvider> {
    if let Ok(searxng_url) = scout_core::paths::env_var("SCOUT_SEARXNG_URL") {
        if !searxng_url.trim().is_empty() {
            return Box::new(SearXngProvider::new(searxng_url));
        }
    }

    if let Ok(brave_key) = scout_core::paths::env_var("SCOUT_BRAVE_API_KEY") {
        if !brave_key.trim().is_empty() {
            return Box::new(BraveProvider::new(brave_key));
        }
    }

    Box::new(DuckDuckGoProvider::new())
}

pub struct SearXngProvider {
    base_url: String,
    client: Client,
}

impl SearXngProvider {
    pub fn new(base_url: String) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("scout/0.1.0")
            .build()
            .expect("searxng client");
        Self { base_url, client }
    }
}

impl SearchProvider for SearXngProvider {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let url = format!(
            "{}/search?q={}&format=json",
            self.base_url.trim_end_matches('/'),
            urlencoding(query)
        );
        let resp = self.client.get(&url).send()?.json::<serde_json::Value>()?;

        let mut hits = Vec::new();
        if let Some(results) = resp.get("results").and_then(|r| r.as_array()) {
            for item in results.iter().take(limit) {
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let url = item
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let snippet = item
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                if !url.is_empty() {
                    hits.push(Hit {
                        title,
                        url,
                        snippet,
                    });
                }
            }
        }

        Ok(hits)
    }
}

pub struct BraveProvider {
    api_key: String,
    client: Client,
}

impl BraveProvider {
    pub fn new(api_key: String) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("scout/0.1.0")
            .build()
            .expect("brave client");
        Self { api_key, client }
    }
}

impl SearchProvider for BraveProvider {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let url = format!(
            "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
            urlencoding(query),
            limit
        );
        let resp = self
            .client
            .get(&url)
            .header("X-Subscription-Token", &self.api_key)
            .header("Accept", "application/json")
            .send()?
            .json::<serde_json::Value>()?;

        let mut hits = Vec::new();
        if let Some(results) = resp
            .get("web")
            .and_then(|w| w.get("results"))
            .and_then(|r| r.as_array())
        {
            for item in results.iter().take(limit) {
                let title = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let url = item
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let snippet = item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                if !url.is_empty() {
                    hits.push(Hit {
                        title,
                        url,
                        snippet,
                    });
                }
            }
        }

        Ok(hits)
    }
}

pub struct DuckDuckGoProvider {
    client: Client,
}

impl Default for DuckDuckGoProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl DuckDuckGoProvider {
    pub fn new() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .build()
            .expect("ddg client");
        Self { client }
    }
}

impl SearchProvider for DuckDuckGoProvider {
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let url = "https://html.duckduckgo.com/html/";
        let params = [("q", query)];

        let resp = self.client.post(url).form(&params).send()?.text()?;
        parse_duckduckgo_html(&resp, limit)
    }
}

pub fn parse_duckduckgo_html(html: &str, limit: usize) -> Result<Vec<Hit>> {
    let doc = Html::parse_document(html);
    static RESULT_SEL: OnceLock<Selector> = OnceLock::new();
    static TITLE_SEL: OnceLock<Selector> = OnceLock::new();
    static SNIPPET_SEL: OnceLock<Selector> = OnceLock::new();

    let result_sel = RESULT_SEL.get_or_init(|| Selector::parse(".result").unwrap());
    let title_sel = TITLE_SEL.get_or_init(|| Selector::parse(".result__a").unwrap());
    let snippet_sel = SNIPPET_SEL.get_or_init(|| Selector::parse(".result__snippet").unwrap());

    let mut hits = Vec::new();
    for el in doc.select(result_sel) {
        if hits.len() >= limit {
            break;
        }

        if let Some(a) = el.select(title_sel).next() {
            let title = a.text().collect::<Vec<_>>().join(" ").trim().to_string();
            let raw_url = a.value().attr("href").unwrap_or("");

            // DDG redirect URLs look like: //duckduckgo.com/l/?uddg=https%3A%2F%2F...
            let url = if let Some(pos) = raw_url.find("uddg=") {
                let encoded = &raw_url[pos + 5..];
                let end = encoded.find('&').unwrap_or(encoded.len());
                urldecoding(&encoded[..end])
            } else if raw_url.starts_with("//") {
                format!("https:{}", raw_url)
            } else {
                raw_url.to_string()
            };

            let snippet = el
                .select(snippet_sel)
                .next()
                .map(|s| s.text().collect::<Vec<_>>().join(" ").trim().to_string())
                .unwrap_or_default();

            if !url.is_empty() && !title.is_empty() {
                hits.push(Hit {
                    title,
                    url,
                    snippet,
                });
            }
        }
    }

    Ok(hits)
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn urldecoding(s: &str) -> String {
    url::form_urlencoded::parse(s.as_bytes())
        .map(|(k, _)| k.to_string())
        .next()
        .unwrap_or_else(|| s.to_string())
}
