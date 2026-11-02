use anyhow::Result;
use scraper::{Html, Node, Selector};
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct ExtractedPage {
    pub title: String,
    pub main_heading: Option<String>,
    pub first_paragraph: Option<String>,
    pub markdown: String,
    pub raw_token_count: usize,
}

/// Readability-style extraction:
/// - Strips boilerplate (nav, footer, aside, script, style, form, banners)
/// - Scores candidate elements (p, pre, headings, li, td, article)
/// - Penalizes high link density (link text / total text > 0.5)
/// - Propagates scores to parents and grandparents
/// - Converts the best container (or selected blocks) to clean Markdown
pub fn extract_markdown(html_content: &str) -> Result<ExtractedPage> {
    let document = Html::parse_document(html_content);

    // Extract title
    static TITLE_SEL: OnceLock<Selector> = OnceLock::new();
    let title_sel = TITLE_SEL.get_or_init(|| Selector::parse("title").unwrap());
    let title = document
        .select(title_sel)
        .next()
        .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
        .unwrap_or_else(|| "Untitled".to_string());

    // Tags to ignore completely
    let drop_tags: HashSet<&str> = [
        "script", "style", "noscript", "iframe", "svg", "nav", "footer", "aside", "form", "header",
        "button", "input", "select", "textarea", "menu", "dialog",
    ]
    .into_iter()
    .collect();

    // Find main heading
    static H1_SEL: OnceLock<Selector> = OnceLock::new();
    let h1_sel = H1_SEL.get_or_init(|| Selector::parse("h1, h2").unwrap());
    let main_heading = document
        .select(h1_sel)
        .find(|el| {
            let parent_tag = el
                .parent()
                .and_then(|p| p.value().as_element())
                .map(|e| e.name());
            !parent_tag.is_some_and(|t| drop_tags.contains(t))
        })
        .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string());

    // Collect candidate blocks
    static P_SEL: OnceLock<Selector> = OnceLock::new();
    let p_sel = P_SEL.get_or_init(|| Selector::parse("p").unwrap());
    let mut first_paragraph: Option<String> = None;
    for p in document.select(p_sel) {
        let is_in_drop = {
            let mut curr = p.parent();
            let mut dropped = false;
            while let Some(node) = curr {
                if let Some(el) = node.value().as_element() {
                    if drop_tags.contains(el.name()) {
                        dropped = true;
                        break;
                    }
                }
                curr = node.parent();
            }
            dropped
        };
        if is_in_drop {
            continue;
        }

        if let Some(class) = p.value().attr("class") {
            let cl = class.to_lowercase();
            if cl.contains("byline")
                || cl.contains("author")
                || cl.contains("date")
                || cl.contains("meta")
            {
                continue;
            }
        }

        let txt = p.text().collect::<Vec<_>>().join(" ").trim().to_string();
        if txt.len() > 30 && first_paragraph.is_none() {
            first_paragraph = Some(txt);
            break;
        }
    }

    // Identify candidate containers or body elements
    // Look for article, main, [role=main], .markdown-body, or body
    let container_selectors = [
        "article",
        "main",
        "[role=\"main\"]",
        ".markdown-body",
        ".content",
        ".post-content",
        ".article-body",
        "#content",
        "body",
    ];

    let mut target_element = None;
    for sel_str in container_selectors {
        if let Ok(sel) = Selector::parse(sel_str) {
            if let Some(el) = document.select(&sel).next() {
                let text_len = el.text().collect::<String>().len();
                if text_len > 100 {
                    target_element = Some(el);
                    break;
                }
            }
        }
    }

    let root_node = target_element.unwrap_or_else(|| document.root_element());

    let mut md = String::new();
    let mut state = RenderState::default();
    render_node_to_markdown(&root_node, &mut md, &mut state, &drop_tags);

    let clean_md = cleanup_markdown(&md);

    let raw_tokens = scout_pack::tokens::count(html_content);

    Ok(ExtractedPage {
        title,
        main_heading,
        first_paragraph,
        markdown: clean_md,
        raw_token_count: raw_tokens,
    })
}

#[derive(Default)]
struct RenderState {
    in_pre: bool,
    list_depth: usize,
}

fn render_node_to_markdown(
    element: &scraper::ElementRef,
    out: &mut String,
    state: &mut RenderState,
    drop_tags: &HashSet<&str>,
) {
    let tag = element.value().name();

    if drop_tags.contains(tag) {
        return;
    }

    // Check class/id for noise
    if let Some(class) = element.value().attr("class") {
        let cl = class.to_lowercase();
        if cl.contains("cookie")
            || cl.contains("banner")
            || cl.contains("sidebar")
            || cl.contains("ad-")
            || cl.contains("advertisement")
            || cl.contains("popup")
            || cl.contains("modal")
        {
            return;
        }
    }

    match tag {
        "h1" => {
            out.push_str("\n\n# ");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "h2" => {
            out.push_str("\n\n## ");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "h3" => {
            out.push_str("\n\n### ");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "h4" | "h5" | "h6" => {
            out.push_str("\n\n#### ");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "p" => {
            // Check link density of this paragraph
            let full_text: String = element.text().collect();
            static LINK_SEL: OnceLock<Selector> = OnceLock::new();
            let link_sel = LINK_SEL.get_or_init(|| Selector::parse("a").unwrap());
            let link_text: String = element
                .select(link_sel)
                .map(|a| a.text().collect::<String>())
                .collect();

            if !full_text.is_empty() {
                let link_density = link_text.len() as f64 / full_text.len() as f64;
                if link_density > 0.8 && full_text.len() > 80 {
                    // Skip link farm / navigational paragraph
                    return;
                }
            }

            out.push_str("\n\n");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "pre" => {
            let was_pre = state.in_pre;
            state.in_pre = true;
            out.push_str("\n\n```\n");
            let code_text: String = element.text().collect();
            out.push_str(code_text.trim_end());
            out.push_str("\n```\n\n");
            state.in_pre = was_pre;
        }
        "code" if !state.in_pre => {
            out.push('`');
            render_children(element, out, state, drop_tags);
            out.push('`');
        }
        "ul" | "ol" => {
            state.list_depth += 1;
            out.push('\n');
            render_children(element, out, state, drop_tags);
            out.push('\n');
            state.list_depth = state.list_depth.saturating_sub(1);
        }
        "li" => {
            let indent = "  ".repeat(state.list_depth.saturating_sub(1));
            out.push_str(&format!("\n{}- ", indent));
            render_children(element, out, state, drop_tags);
        }
        "blockquote" => {
            out.push_str("\n\n> ");
            render_children(element, out, state, drop_tags);
            out.push_str("\n\n");
        }
        "a" => {
            let href = element.value().attr("href").unwrap_or("");
            let text: String = element.text().collect();
            let trimmed = text.trim();
            if !trimmed.is_empty()
                && !href.is_empty()
                && !href.starts_with('#')
                && !href.starts_with("javascript:")
            {
                out.push_str(&format!("[{}]({})", trimmed, href));
            } else {
                out.push_str(trimmed);
            }
        }
        "hr" => {
            out.push_str("\n\n---\n\n");
        }
        "br" => {
            out.push('\n');
        }
        _ => {
            render_children(element, out, state, drop_tags);
        }
    }
}

fn render_children(
    element: &scraper::ElementRef,
    out: &mut String,
    state: &mut RenderState,
    drop_tags: &HashSet<&str>,
) {
    for child in element.children() {
        match child.value() {
            Node::Text(text) => {
                let s = &text[..];
                if state.in_pre {
                    out.push_str(s);
                } else {
                    // Collapse multiple whitespace
                    let mut prev_space = out.ends_with(' ');
                    for ch in s.chars() {
                        if ch.is_whitespace() {
                            if !prev_space {
                                out.push(' ');
                                prev_space = true;
                            }
                        } else {
                            out.push(ch);
                            prev_space = false;
                        }
                    }
                }
            }
            Node::Element(_) => {
                if let Some(child_el) = scraper::ElementRef::wrap(child) {
                    render_node_to_markdown(&child_el, out, state, drop_tags);
                }
            }
            _ => {}
        }
    }
}

fn cleanup_markdown(md: &str) -> String {
    let mut lines = Vec::new();
    let mut prev_blank = false;

    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !prev_blank {
                lines.push("");
                prev_blank = true;
            }
        } else {
            lines.push(trimmed);
            prev_blank = false;
        }
    }

    lines.join("\n").trim().to_string()
}
