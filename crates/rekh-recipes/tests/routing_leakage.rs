use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn normalize_text(text: &str) -> String {
    let mut out = String::new();
    let lower = text.to_lowercase();
    for ch in lower.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    // Collapse consecutive whitespace
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_queries(path: &Path) -> Vec<String> {
    let content = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("Failed to read eval file {:?}: {}", path, e));
    let mut queries = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("query = ") {
            let q = trimmed
                .trim_start_matches("query = ")
                .trim_matches('"')
                .to_string();
            queries.push(q);
        }
    }
    queries
}

fn extract_3grams(query: &str) -> Vec<String> {
    let norm = normalize_text(query);
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.len() < 3 {
        return Vec::new();
    }
    let mut grams = Vec::new();
    for i in 0..=(words.len() - 3) {
        grams.push(format!("{} {} {}", words[i], words[i + 1], words[i + 2]));
    }
    grams
}

fn extract_content_2grams(query: &str, stopwords: &HashSet<&str>) -> Vec<String> {
    let norm = normalize_text(query);
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.len() < 2 {
        return Vec::new();
    }
    let mut grams = Vec::new();
    for i in 0..=(words.len() - 2) {
        let w1 = words[i];
        let w2 = words[i + 1];
        if !stopwords.contains(w1) && !stopwords.contains(w2) {
            grams.push(format!("{} {}", w1, w2));
        }
    }
    grams
}

#[test]
fn test_no_eval_routing_leakage_in_router_or_recipes() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root_dir = manifest_dir.parent().unwrap().parent().unwrap();

    let eval_files = [
        root_dir.join("eval/routing.toml"),
        root_dir.join("eval/routing_heldout.toml"),
        root_dir.join("eval/routing_blind.toml"),
        root_dir.join("eval/routing_blind2.toml"),
        root_dir.join("eval/routing_blind3.toml"),
    ];

    let mut all_queries = Vec::new();
    for path in &eval_files {
        if path.exists() {
            all_queries.extend(extract_queries(path));
        } else {
            panic!("Required eval file does not exist: {:?}", path);
        }
    }
    assert!(!all_queries.is_empty(), "Eval queries must not be empty");

    // Standard English stopwords and contraction particles (~150 words)
    let stopwords: HashSet<&str> = [
        "a",
        "about",
        "above",
        "after",
        "again",
        "against",
        "all",
        "am",
        "an",
        "and",
        "any",
        "are",
        "aren't",
        "as",
        "at",
        "be",
        "because",
        "been",
        "before",
        "being",
        "below",
        "between",
        "both",
        "but",
        "by",
        "can",
        "can't",
        "cannot",
        "could",
        "couldn't",
        "did",
        "didn't",
        "do",
        "does",
        "doesn't",
        "doing",
        "don",
        "don't",
        "down",
        "during",
        "each",
        "few",
        "for",
        "from",
        "further",
        "had",
        "hadn't",
        "has",
        "hasn't",
        "have",
        "haven't",
        "having",
        "he",
        "he'd",
        "he'll",
        "he's",
        "her",
        "here",
        "here's",
        "hers",
        "herself",
        "him",
        "himself",
        "his",
        "how",
        "how's",
        "i",
        "i'd",
        "i'll",
        "i'm",
        "i've",
        "if",
        "in",
        "into",
        "is",
        "isn't",
        "it",
        "it's",
        "its",
        "itself",
        "let's",
        "me",
        "more",
        "most",
        "mustn't",
        "my",
        "myself",
        "no",
        "nor",
        "not",
        "of",
        "off",
        "on",
        "once",
        "only",
        "or",
        "other",
        "ought",
        "our",
        "ours",
        "ourselves",
        "out",
        "over",
        "own",
        "same",
        "shan't",
        "she",
        "she'd",
        "she'll",
        "she's",
        "should",
        "shouldn't",
        "so",
        "some",
        "such",
        "than",
        "that",
        "that's",
        "the",
        "their",
        "theirs",
        "them",
        "themselves",
        "then",
        "there",
        "there's",
        "these",
        "they",
        "they'd",
        "they'll",
        "they're",
        "they've",
        "this",
        "those",
        "through",
        "to",
        "too",
        "under",
        "until",
        "up",
        "very",
        "was",
        "wasn't",
        "we",
        "we'd",
        "we'll",
        "we're",
        "we've",
        "were",
        "weren't",
        "what",
        "what's",
        "when",
        "when's",
        "where",
        "where's",
        "which",
        "while",
        "who",
        "who's",
        "whom",
        "why",
        "why's",
        "with",
        "won",
        "won't",
        "would",
        "wouldn't",
        "you",
        "you'd",
        "you'll",
        "you're",
        "you've",
        "your",
        "yours",
        "yourself",
        "yourselves",
        "s",
        "t",
        "d",
        "m",
        "re",
        "ve",
        "ll",
    ]
    .into_iter()
    .collect();

    let mut trigrams: HashSet<String> = HashSet::new();
    let mut content_2grams: HashSet<String> = HashSet::new();
    for q in &all_queries {
        for gram in extract_3grams(q) {
            trigrams.insert(gram);
        }
        for gram in extract_content_2grams(q, &stopwords) {
            content_2grams.insert(gram);
        }
    }

    // Allow-list: truly generic 3-grams, at most 10, each with a one-line justification
    let allowlist_3grams: HashSet<&str> = [
        // Generic English function / query framing ("where is the ...")
        "where is the",
        // Generic English interrogation ("how do i ...")
        "how do i",
        // Generic English reference ("what are the ...")
        "what are the",
        // Generic English interrogation ("what is the ...")
        "what is the",
        // Generic English descriptive framing ("overview of the ...")
        "overview of the",
    ]
    .iter()
    .copied()
    .collect();

    assert!(
        allowlist_3grams.len() <= 10,
        "Allow-list must contain at most 10 generic 3-grams"
    );

    // Allow-list: generic content 2-grams, at most 10, each with a justification
    let allowlist_2grams: HashSet<&str> = [
        // 1. Generic unit test runner context
        "unit tests",
        // 2. Common diagnostic recipe phrasing for failing tests
        "failing tests",
        // 3. Standard build tool error vocabulary
        "build error",
        // 4. Standard compiler error vocabulary
        "syntax error",
        // 5. Generic container building terminology
        "docker image",
        // 6. Generic software design guidance inquiry
        "best practice",
        // 7. Generic software engineering method inquiry
        "recommended way",
        // 8. Personalized PageRank exploration artifact
        "repo map",
        // 9. Architectural high-level overview phrasing
        "high level",
        // 10. Direct git diff inspection
        "git diff",
    ]
    .iter()
    .copied()
    .collect();

    assert!(
        allowlist_2grams.len() <= 10,
        "Allow-list must contain at most 10 generic 2-grams"
    );

    // Load route.rs source
    let route_src =
        fs::read_to_string(manifest_dir.join("src/route.rs")).expect("Failed to read src/route.rs");
    let norm_route = format!(" {} ", normalize_text(&route_src));

    // Load all recipes/*.toml
    let recipes_dir = manifest_dir.join("recipes");
    let mut norm_recipes = String::new();
    if recipes_dir.exists() {
        for entry in fs::read_dir(&recipes_dir).expect("read recipes dir") {
            let entry = entry.expect("recipe entry");
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("toml") {
                let content = fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("Failed to read recipe {:?}: {}", path, e));
                norm_recipes.push_str(&format!(" {} ", normalize_text(&content)));
            }
        }
    }

    let mut violations = Vec::new();
    for gram in &trigrams {
        if allowlist_3grams.contains(gram.as_str()) {
            continue;
        }
        let needle = format!(" {gram} ");
        if norm_route.contains(&needle) {
            violations.push((gram.clone(), "3-gram", "src/route.rs"));
        } else if norm_recipes.contains(&needle) {
            violations.push((gram.clone(), "3-gram", "recipes/*.toml"));
        }
    }

    for gram in &content_2grams {
        if allowlist_2grams.contains(gram.as_str()) {
            continue;
        }
        let needle = format!(" {gram} ");
        if norm_route.contains(&needle) {
            violations.push((gram.clone(), "content 2-gram", "src/route.rs"));
        } else if norm_recipes.contains(&needle) {
            violations.push((gram.clone(), "content 2-gram", "recipes/*.toml"));
        }
    }

    if !violations.is_empty() {
        eprintln!(
            "LEAKAGE GUARD VIOLATIONS (found {} leaked n-grams):",
            violations.len()
        );
        for (gram, kind, location) in &violations {
            eprintln!("  - [{}] \"{}\" in {}", kind, gram, location);
        }
        panic!(
            "Leakage guard failed: {} n-grams from eval sets leaked into router or recipe exemplars",
            violations.len()
        );
    }
}
