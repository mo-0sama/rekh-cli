use anyhow::{anyhow, bail, Result};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH, USER_AGENT};
use scout_store::Store;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const MAX_BODY_BYTES: u64 = 5 * 1024 * 1024; // 5 MB cap
const USER_AGENT_STRING: &str = "scout/0.1.0";
const RATE_LIMIT_INTERVAL: Duration = Duration::from_millis(1000); // 1 req/sec per host

pub struct WebFetcher {
    client: Client,
    last_requests: Mutex<HashMap<String, Instant>>,
    robots_cache: Mutex<HashMap<String, (RobotsRules, u64)>>,
}

#[derive(Default, Clone)]
struct RobotsRules {
    disallowed_prefixes: Vec<String>,
}

impl Default for WebFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl WebFetcher {
    pub fn new() -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(USER_AGENT_STRING));

        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .default_headers(headers)
            .gzip(true)
            .brotli(true)
            .build()
            .expect("reqwest client build");

        Self {
            client,
            last_requests: Mutex::new(HashMap::new()),
            robots_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn fetch(&self, url_str: &str, store: Option<&Store>) -> Result<String> {
        let url = Url::parse(url_str).map_err(|e| anyhow!("invalid url: {e}"))?;
        let host = url
            .host_str()
            .ok_or_else(|| anyhow!("url has no host"))?
            .to_string();

        // 1. Check robots.txt
        self.check_robots(&url, &host)?;

        // 2. Enforce per-host rate limit: 1 req/sec
        self.rate_limit(&host);

        // 3. Check HTTP cache in store (24h TTL)
        let cache_key = format!("http_cache:{}", url_str);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        if let Some(s) = store {
            if let Ok(Some(ref cached_json)) = s.cache_get(&cache_key) {
                if let Ok(cached) = serde_json::from_str::<CachedHttp>(cached_json) {
                    if now.saturating_sub(cached.timestamp) < 86400 {
                        // Fresh cache within 24 hours
                        return Ok(cached.body);
                    }
                }
            }
        }

        // 4. Fetch over network
        let mut req = self.client.get(url_str);

        // Add conditional headers if available in store
        let cached_meta = store.and_then(|s| {
            s.cache_get(&cache_key)
                .ok()
                .flatten()
                .and_then(|j| serde_json::from_str::<CachedHttp>(&j).ok())
        });

        if let Some(ref meta) = cached_meta {
            if let Some(ref etag) = meta.etag {
                req = req.header(IF_NONE_MATCH, etag);
            }
            if let Some(ref lm) = meta.last_modified {
                req = req.header(IF_MODIFIED_SINCE, lm);
            }
        }

        let resp = req
            .send()
            .map_err(|e| anyhow!("fetch error for {url_str}: {e}"))?;

        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            if let Some(meta) = cached_meta {
                return Ok(meta.body);
            }
        }

        if !resp.status().is_success() {
            bail!("HTTP error {} for {}", resp.status(), url_str);
        }

        // Read up to 5 MB
        let mut body = Vec::new();
        let mut reader = resp.take(MAX_BODY_BYTES);
        reader.read_to_end(&mut body)?;

        let text = String::from_utf8_lossy(&body).to_string();

        // Save in cache
        if let Some(s) = store {
            let cached = CachedHttp {
                timestamp: now,
                etag: None,
                last_modified: None,
                body: text.clone(),
            };
            if let Ok(json_str) = serde_json::to_string(&cached) {
                let _ = s.cache_put(&cache_key, &json_str);
            }
        }

        Ok(text)
    }

    fn rate_limit(&self, host: &str) {
        let mut table = self.last_requests.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(&last) = table.get(host) {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < RATE_LIMIT_INTERVAL {
                std::thread::sleep(RATE_LIMIT_INTERVAL - elapsed);
            }
        }
        table.insert(host.to_string(), Instant::now());
    }

    fn check_robots(&self, url: &Url, host: &str) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let path = url.path();

        let rules = {
            let mut cache = self.robots_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((rules, ts)) = cache.get(host) {
                if now.saturating_sub(*ts) < 86400 {
                    rules.clone()
                } else {
                    let r = self.fetch_robots(url, host);
                    cache.insert(host.to_string(), (r.clone(), now));
                    r
                }
            } else {
                let r = self.fetch_robots(url, host);
                cache.insert(host.to_string(), (r.clone(), now));
                r
            }
        };

        for disallow in rules.disallowed_prefixes {
            if !disallow.is_empty() && path.starts_with(&disallow) {
                bail!("fetching {url} disallowed by robots.txt (rule: {disallow})");
            }
        }

        Ok(())
    }

    fn fetch_robots(&self, url: &Url, host: &str) -> RobotsRules {
        let robots_url = format!("{}://{}/robots.txt", url.scheme(), host);
        let resp = match self
            .client
            .get(&robots_url)
            .timeout(Duration::from_secs(5))
            .send()
        {
            Ok(r) if r.status().is_success() => r,
            _ => return RobotsRules::default(),
        };

        let text = resp.text().unwrap_or_default();
        parse_robots_txt(&text)
    }
}

fn parse_robots_txt(text: &str) -> RobotsRules {
    let mut disallowed = Vec::new();
    let mut active = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }

        let parts: Vec<&str> = trimmed.splitn(2, ':').collect();
        if parts.len() < 2 {
            continue;
        }

        let key = parts[0].trim().to_lowercase();
        let val = parts[1].trim();

        if key == "user-agent" {
            active = val == "*" || val.to_lowercase() == "scout";
        } else if active && key == "disallow" && !val.is_empty() {
            disallowed.push(val.to_string());
        }
    }

    RobotsRules {
        disallowed_prefixes: disallowed,
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedHttp {
    timestamp: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    body: String,
}
