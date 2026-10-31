use scout_pack::tokens::count as count_tokens;
use std::collections::{HashMap, HashSet};

/// Extractive reduction using TextRank and BM25 relevance against query.
/// Keeps the top sentences in their original document order under the token budget.
pub fn reduce_markdown(markdown: &str, query: Option<&str>, budget: usize) -> String {
    let units = split_into_units(markdown);
    if units.is_empty() {
        return String::new();
    }

    let total_tokens: usize = units.iter().map(|u| count_tokens(&u.text)).sum();
    if total_tokens <= budget {
        return markdown.trim().to_string();
    }

    // Compute TextRank scores
    let textrank_scores = compute_textrank(&units);

    // Compute BM25 scores
    let bm25_scores = compute_bm25(&units, query);

    // Combine scores
    let query_lower = query.map(|q| q.to_lowercase());
    let mut scored_indices: Vec<(usize, f64)> = units
        .iter()
        .enumerate()
        .map(|(i, unit)| {
            let tr = textrank_scores.get(&i).copied().unwrap_or(0.1);
            let bm = bm25_scores.get(&i).copied().unwrap_or(0.0);

            let mut final_score = 0.5 * tr + 0.5 * bm;

            // Headings and code blocks matching query terms are boosted
            if unit.is_heading {
                final_score += 1.5;
            }
            if unit.is_code {
                if let Some(ref q) = query_lower {
                    let unit_lower = unit.text.to_lowercase();
                    if q.split_whitespace().any(|term| unit_lower.contains(term)) {
                        final_score = 9.0;
                    } else {
                        final_score = 0.2;
                    }
                } else {
                    final_score = 1.0;
                }
            }

            (i, final_score)
        })
        .collect();

    // Sort by score descending to pick top units
    scored_indices.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    // Greedily pick units under budget
    let mut selected_indices = HashSet::new();
    let mut current_tokens = 0;

    for (idx, _) in scored_indices {
        let tok = count_tokens(&units[idx].text);
        if current_tokens + tok <= budget || selected_indices.is_empty() {
            selected_indices.insert(idx);
            current_tokens += tok;
        }
    }

    // Emit in original document order
    let mut out = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        if selected_indices.contains(&i) {
            out.push(unit.text.as_str());
        }
    }

    out.join("\n\n").trim().to_string()
}

#[derive(Debug, Clone)]
struct Unit {
    text: String,
    is_code: bool,
    is_heading: bool,
    words: HashSet<String>,
}

fn split_into_units(markdown: &str) -> Vec<Unit> {
    let mut units = Vec::new();
    let lines: Vec<&str> = markdown.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim();
        if line.is_empty() {
            i += 1;
            continue;
        }

        // Check for fenced code block
        if line.starts_with("```") {
            let mut code = line.to_string();
            i += 1;
            while i < lines.len() {
                let code_line = lines[i];
                code.push('\n');
                code.push_str(code_line);
                if code_line.trim().starts_with("```") {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let words = tokenize_words(&code);
            units.push(Unit {
                text: code,
                is_code: true,
                is_heading: false,
                words,
            });
            continue;
        }

        // Check for heading
        if line.starts_with('#') {
            let words = tokenize_words(line);
            units.push(Unit {
                text: line.to_string(),
                is_code: false,
                is_heading: true,
                words,
            });
            i += 1;
            continue;
        }

        // Normal paragraph: split into sentences
        let sentences = split_sentences(line);
        for s in sentences {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let words = tokenize_words(trimmed);
                units.push(Unit {
                    text: trimmed.to_string(),
                    is_code: false,
                    is_heading: false,
                    words,
                });
            }
        }
        i += 1;
    }

    units
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();

    let mut idx = 0;
    while idx < len {
        let c = chars[idx];
        current.push(c);

        if matches!(c, '.' | '!' | '?' | '؟' | '۔' | '。') && idx + 1 < len {
            // Check next char is whitespace and the next word starts a new sentence: uppercase
            // in cased scripts, any letter in caseless ones (Arabic, CJK)
            if chars[idx + 1].is_whitespace() {
                let next_char = chars[(idx + 1)..len]
                    .iter()
                    .find(|&&ch| !ch.is_whitespace())
                    .copied();
                if let Some(nc) = next_char {
                    if nc.is_uppercase() || (nc.is_alphabetic() && !nc.is_lowercase()) {
                        sentences.push(current.trim().to_string());
                        current.clear();
                    }
                }
            }
        }
        idx += 1;
    }

    if !current.trim().is_empty() {
        sentences.push(current.trim().to_string());
    }

    sentences
}

fn tokenize_words(text: &str) -> HashSet<String> {
    let stop_words: HashSet<&str> = [
        "the", "a", "an", "in", "on", "at", "is", "are", "was", "were", "to", "of", "for", "with",
        "by", "and", "or", "but", "that", "this", "it", "as", "be", "from", "has", "have", "had",
        "which", "their", "will", "can", "they",
    ]
    .into_iter()
    .collect();

    let normalized;
    let text = if scout_core::text::has_arabic(text) {
        normalized = scout_core::text::normalize_arabic(text);
        normalized.as_str()
    } else {
        text
    };
    let mut words = HashSet::new();
    for token in text.split(|c: char| !c.is_alphanumeric()) {
        if scout_core::text::has_arabic(token) {
            if token.chars().count() >= 3 && !scout_core::text::is_arabic_stopword(token) {
                words.insert(scout_core::text::light_stem(token));
            }
            continue;
        }
        let lower = token.to_lowercase();
        if lower.len() >= 3 && !stop_words.contains(lower.as_str()) {
            words.insert(lower);
        }
    }
    words
}

fn compute_textrank(units: &[Unit]) -> HashMap<usize, f64> {
    let n = units.len();
    if n == 0 {
        return HashMap::new();
    }
    if n == 1 {
        let mut m = HashMap::new();
        m.insert(0, 1.0);
        return m;
    }

    // Similarity matrix: word overlap / (log(len1) + log(len2))
    let mut matrix = vec![vec![0.0f64; n]; n];
    let mut row_sums = vec![0.0f64; n];

    for i in 0..n {
        for j in (i + 1)..n {
            let common = units[i].words.intersection(&units[j].words).count();
            if common > 0 {
                let denom =
                    (units[i].words.len() as f64).ln() + (units[j].words.len() as f64).ln() + 1.0;
                let sim = common as f64 / denom;
                matrix[i][j] = sim;
                matrix[j][i] = sim;
                row_sums[i] += sim;
                row_sums[j] += sim;
            }
        }
    }

    // Power iteration PageRank
    let d = 0.85;
    let mut scores = vec![1.0f64 / n as f64; n];

    for _ in 0..20 {
        let mut next_scores = vec![(1.0 - d) / n as f64; n];
        for i in 0..n {
            for j in 0..n {
                if matrix[j][i] > 0.0 && row_sums[j] > 0.0 {
                    next_scores[i] += d * (matrix[j][i] / row_sums[j]) * scores[j];
                }
            }
        }
        scores = next_scores;
    }

    // Normalize max score to 1.0
    let max_score = scores.iter().cloned().fold(0.0f64, f64::max);
    let mut out = HashMap::new();
    for (i, &s) in scores.iter().enumerate() {
        let norm = if max_score > 0.0 { s / max_score } else { 0.5 };
        out.insert(i, norm);
    }
    out
}

fn compute_bm25(units: &[Unit], query: Option<&str>) -> HashMap<usize, f64> {
    let mut out = HashMap::new();
    let q = match query {
        Some(s) if !s.trim().is_empty() => s,
        _ => return out,
    };

    let q_words = tokenize_words(q);
    if q_words.is_empty() {
        return out;
    }

    let mut max_score = 0.0f64;
    for (i, unit) in units.iter().enumerate() {
        let overlap = unit.words.intersection(&q_words).count();
        let score = overlap as f64;
        if score > max_score {
            max_score = score;
        }
        out.insert(i, score);
    }

    if max_score > 0.0 {
        for s in out.values_mut() {
            *s /= max_score;
        }
    }

    out
}
