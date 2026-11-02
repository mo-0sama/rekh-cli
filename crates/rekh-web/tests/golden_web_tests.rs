use rekh_web::extract::extract_markdown;
use rekh_web::provider::parse_duckduckgo_html;
use rekh_web::reduce::reduce_markdown;
use std::fs;

#[test]
fn test_blog_fixture_extraction() {
    let html = fs::read_to_string("tests/fixtures/blog.html").unwrap();
    let res = extract_markdown(&html).unwrap();

    // Verify main heading and first paragraph are preserved
    assert_eq!(
        res.main_heading.as_deref(),
        Some("Understanding Modern Rust Architecture")
    );
    let p = res.first_paragraph.expect("first paragraph present");
    assert!(p.contains("Rust has completely transformed systems programming"));

    // Verify boilerplate is dropped
    assert!(!res.markdown.contains("We use cookies to improve"));
    assert!(!res.markdown.contains("Buy our sponsored developer product"));
    assert!(!res.markdown.contains("Privacy Policy"));
    assert!(!res.markdown.contains("analytics tracking code"));

    // Verify content is preserved
    assert!(res.markdown.contains("Decoupled Domain Layer"));
    assert!(res.markdown.contains("calculate_score"));

    // Accept criteria: extracted Markdown is <= 25% of the HTML tokens
    let raw_tokens = rekh_pack::tokens::count(&html);
    let extracted_tokens = rekh_pack::tokens::count(&res.markdown);
    let ratio = extracted_tokens as f64 / raw_tokens as f64;
    println!(
        "Blog fixture: raw={}, extracted={}, ratio={:.2}",
        raw_tokens, extracted_tokens, ratio
    );
    assert!(
        ratio <= 0.15,
        "Extracted markdown ratio should be <= 15%, got {:.2}",
        ratio
    );
}

#[test]
fn test_docs_fixture_extraction() {
    let html = fs::read_to_string("tests/fixtures/docs.html").unwrap();
    let res = extract_markdown(&html).unwrap();

    assert_eq!(
        res.main_heading.as_deref(),
        Some("Engine Routing Service API Reference")
    );
    let p = res.first_paragraph.expect("first paragraph present");
    assert!(p.contains("The Routing Service coordinates incoming workload requests"));

    // Nav tree and footer dropped
    assert!(!res.markdown.contains("Getting Started"));
    assert!(!res
        .markdown
        .contains("Documentation built with Antigravity Engine"));

    // Code block preserved
    assert!(res.markdown.contains("IRouterService"));
    assert!(res.markdown.contains("ResolveRouteAsync"));

    let raw_tokens = rekh_pack::tokens::count(&html);
    let extracted_tokens = rekh_pack::tokens::count(&res.markdown);
    let ratio = extracted_tokens as f64 / raw_tokens as f64;
    println!(
        "Docs fixture: raw={}, extracted={}, ratio={:.2}",
        raw_tokens, extracted_tokens, ratio
    );
    assert!(
        ratio <= 0.15,
        "Extracted markdown ratio should be <= 15%, got {:.2}",
        ratio
    );
}

#[test]
fn test_github_fixture_extraction() {
    let html = fs::read_to_string("tests/fixtures/github.html").unwrap();
    let res = extract_markdown(&html).unwrap();

    assert_eq!(
        res.main_heading.as_deref(),
        Some("Rekh: Deterministic Legwork Engine")
    );
    let p = res.first_paragraph.expect("first paragraph present");
    assert!(p.contains("Rekh is an ultra-fast local engine"));

    // Global navigation and commits dropped
    assert!(!res.markdown.contains("Pull requests"));
    assert!(!res.markdown.contains("254 commits"));
    assert!(!res.markdown.contains("example.org"));

    // Quick start preserved
    assert!(res
        .markdown
        .contains("cargo install --path crates/rekh-cli"));

    let raw_tokens = rekh_pack::tokens::count(&html);
    let extracted_tokens = rekh_pack::tokens::count(&res.markdown);
    let ratio = extracted_tokens as f64 / raw_tokens as f64;
    println!(
        "GitHub fixture: raw={}, extracted={}, ratio={:.2}",
        raw_tokens, extracted_tokens, ratio
    );
    assert!(
        ratio <= 0.15,
        "Extracted markdown ratio should be <= 15%, got {:.2}",
        ratio
    );
}

#[test]
fn test_textrank_and_bm25_reduction() {
    let html = fs::read_to_string("tests/fixtures/blog.html").unwrap();
    let res = extract_markdown(&html).unwrap();

    // Reduce to 100 tokens with a focus query on "architecture domain"
    let reduced = reduce_markdown(&res.markdown, Some("architecture domain layer"), 100);
    let tokens = rekh_pack::tokens::count(&reduced);

    assert!(
        tokens <= 100,
        "Reduced tokens {} must fit budget 100",
        tokens
    );
    assert!(reduced.contains("Domain") || reduced.contains("architecture"));
}

#[test]
fn test_duckduckgo_html_parser() {
    let mock_html = r#"
        <div class="result">
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fgithub.com%2Fengine%2Frekh&rut=1">Rekh Engine</a>
            <div class="result__snippet">Deterministic legwork engine for LLM agents and fast search.</div>
        </div>
        <div class="result">
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fcrates.io%2Fcrates%2Frekh&rut=1">Crates.io Rekh</a>
            <div class="result__snippet">Rust package for repository indexing.</div>
        </div>
    "#;

    let hits = parse_duckduckgo_html(mock_html, 5).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].title, "Rekh Engine");
    assert_eq!(hits[0].url, "https://github.com/engine/rekh");
    assert!(hits[0].snippet.contains("Deterministic legwork"));
}

#[test]
#[ignore]
fn test_live_web_fetch() {
    let fetcher = rekh_web::fetch::WebFetcher::new();
    let res = fetcher.fetch("https://example.com", None).unwrap();
    assert!(res.contains("Example Domain"));
}
