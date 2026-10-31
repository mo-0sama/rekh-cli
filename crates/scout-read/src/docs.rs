//! Markdown and prose: a heading tree where each section keeps its first sentence.

use scout_pack::tokens::count;

const SENTENCE_END: &[char] = &['.', '!', '?', '؟', '。', '۔'];

/// First sentence of `para`, cut at a sentence mark followed by space or the end. Works for
/// Arabic (`؟`, `.`) and CJK as well as Latin text.
pub fn first_sentence(para: &str, max_chars: usize) -> String {
    let flat: String = para.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    let mut end = chars.len();
    for (i, c) in chars.iter().enumerate() {
        if SENTENCE_END.contains(c) && chars.get(i + 1).is_none_or(|n| n.is_whitespace()) {
            end = i + 1;
            break;
        }
    }
    let end = end.min(max_chars);
    let mut s: String = chars[..end].iter().collect();
    if end < chars.len() && !s.ends_with(SENTENCE_END) {
        s.push('…');
    }
    s
}

struct Section {
    level: usize,
    title: String,
    lead: String,
}

fn parse_sections(md: &str) -> (String, Vec<Section>) {
    let mut sections: Vec<Section> = Vec::new();
    let mut preamble = String::new();
    let mut in_fence = false;
    let mut para = String::new();
    let mut lead_set = false;
    let flush = |para: &mut String,
                 sections: &mut Vec<Section>,
                 preamble: &mut String,
                 lead_set: &mut bool| {
        if para.trim().is_empty() {
            para.clear();
            return;
        }
        match sections.last_mut() {
            Some(s) if !*lead_set => {
                s.lead = std::mem::take(para);
                *lead_set = true;
            }
            None if preamble.is_empty() => *preamble = std::mem::take(para),
            _ => para.clear(),
        }
    };
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = t.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && t.chars().nth(hashes).is_some_and(char::is_whitespace) {
            flush(&mut para, &mut sections, &mut preamble, &mut lead_set);
            sections.push(Section {
                level: hashes,
                title: t[hashes..].trim().trim_end_matches('#').trim().to_string(),
                lead: String::new(),
            });
            lead_set = false;
        } else if t.is_empty() {
            flush(&mut para, &mut sections, &mut preamble, &mut lead_set);
        } else if !t.starts_with('|') && !t.starts_with("<!--") {
            para.push(' ');
            para.push_str(t);
        }
    }
    flush(&mut para, &mut sections, &mut preamble, &mut lead_set);
    (preamble, sections)
}

/// Heading tree, shrunk (shorter sentences, then fewer levels) until it fits `budget`.
/// `None` when the text has no headings.
pub fn outline_markdown(md: &str, budget: usize) -> Option<String> {
    let (preamble, sections) = parse_sections(md);
    if sections.is_empty() {
        return None;
    }
    let min_level = sections.iter().map(|s| s.level).min().unwrap_or(1);
    let mut fallback: Vec<String> = Vec::new();
    for max_depth in (1..=6).rev() {
        for sentence in [200usize, 110, 60, 0] {
            let mut lines = Vec::new();
            if !preamble.is_empty() && sentence > 0 {
                lines.push(first_sentence(&preamble, sentence));
            }
            let mut hidden = 0usize;
            for s in &sections {
                let depth = s.level - min_level + 1;
                if depth > max_depth {
                    hidden += 1;
                    continue;
                }
                let indent = "  ".repeat(depth - 1);
                let mut line = format!("{indent}{} {}", "#".repeat(s.level), s.title);
                if sentence > 0 && !s.lead.is_empty() {
                    line.push_str(" — ");
                    line.push_str(&first_sentence(&s.lead, sentence));
                }
                lines.push(line);
            }
            if hidden > 0 {
                lines.push(format!("… {hidden} deeper sections"));
            }
            let joined = lines.join("\n");
            // A depth cut that hides most of the document is worse than truncating the tail.
            if count(&joined) <= budget && hidden * 2 <= sections.len() {
                return Some(joined);
            }
            if max_depth == 6 && sentence == 60 {
                fallback = lines;
            }
        }
    }
    // Too many sections even without leads: keep the first ones that fit.
    let total = fallback.len();
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    for l in &fallback {
        used += count(l) + 1;
        if used > budget.saturating_sub(12) && !kept.is_empty() {
            break;
        }
        kept.push(l.clone());
    }
    if kept.len() < total {
        kept.push(format!("… {} more lines", total - kept.len()));
    }
    Some(kept.join("\n"))
}
