use crate::extract::extract_markdown;
use crate::fetch::WebFetcher;
use anyhow::Result;
use scout_store::Store;
use scraper::{Html, Selector};
use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;
use url::Url;

pub struct CrawlPage {
    pub url: String,
    pub title: String,
    pub markdown: String,
}

pub fn crawl_docs(
    start_url: &str,
    depth: usize,
    max_pages: usize,
    fetcher: &WebFetcher,
    store: Option<&Store>,
) -> Result<Vec<CrawlPage>> {
    let base = Url::parse(start_url)?;
    let base_host = base.host_str().unwrap_or("").to_string();

    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    let mut results: Vec<CrawlPage> = Vec::new();

    // Try sitemap.xml first if depth >= 2
    if depth >= 2 {
        let sitemap_url = format!("{}://{}/sitemap.xml", base.scheme(), base_host);
        if let Ok(xml) = fetcher.fetch(&sitemap_url, store) {
            let urls = parse_sitemap_urls(&xml, &base_host);
            for u in urls.into_iter().take(max_pages) {
                queue.push_back((u, 1));
            }
        }
    }

    if queue.is_empty() {
        queue.push_back((start_url.to_string(), 0));
    }

    static LINK_SEL: OnceLock<Selector> = OnceLock::new();
    let link_sel = LINK_SEL.get_or_init(|| Selector::parse("a[href]").unwrap());

    while let Some((curr_url, d)) = queue.pop_front() {
        if results.len() >= max_pages {
            break;
        }

        let normalized = normalize_url(&curr_url);
        if visited.contains(&normalized) {
            continue;
        }
        visited.insert(normalized.clone());

        let html = match fetcher.fetch(&curr_url, store) {
            Ok(h) => h,
            Err(_) => continue,
        };

        if let Ok(extracted) = extract_markdown(&html) {
            results.push(CrawlPage {
                url: curr_url.clone(),
                title: extracted.title,
                markdown: extracted.markdown,
            });
        }

        // Discover more links if depth allows
        if d < depth {
            let doc = Html::parse_document(&html);
            for el in doc.select(link_sel) {
                if let Some(href) = el.value().attr("href") {
                    if let Ok(joined) = base.join(href) {
                        if joined.host_str() == Some(&base_host) {
                            let norm_joined = normalize_url(joined.as_str());
                            if !visited.contains(&norm_joined) {
                                queue.push_back((norm_joined, d + 1));
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(results)
}

fn normalize_url(u: &str) -> String {
    if let Ok(mut parsed) = Url::parse(u) {
        parsed.set_fragment(None);
        parsed.set_query(None);
        parsed.to_string().trim_end_matches('/').to_string()
    } else {
        u.to_string()
    }
}

fn parse_sitemap_urls(xml: &str, host: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let doc = Html::parse_fragment(xml);
    static LOC_SEL: OnceLock<Selector> = OnceLock::new();
    let loc_sel = LOC_SEL.get_or_init(|| Selector::parse("loc").unwrap());

    for el in doc.select(loc_sel) {
        let text = el.text().collect::<String>().trim().to_string();
        if let Ok(parsed) = Url::parse(&text) {
            if parsed.host_str() == Some(host) {
                urls.push(text);
            }
        }
    }

    urls
}
