use crate::schema::Recipe;
use aho_corasick::{AhoCorasick, MatchKind};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub enum RouteDecision {
    Selected {
        recipe: Recipe,
        confidence: f64,
    },
    Ambiguous {
        top_candidates: Vec<(String, String, f64)>,
    }, // (name, description, confidence)
}

struct IntentRule {
    pattern: Regex,
    target: &'static str,
    weight: f64,
    #[allow(dead_code)]
    comment: &'static str,
}

/// Masks workspace symbols and file paths using Aho-Corasick before intent routing,
/// preventing symbol names (e.g. BuildManager, TestRunner) from falsely matching
/// action keywords, and extracting the matched entity as the recipe focus.
pub fn mask_entities(
    task: &str,
    symbols: &[String],
    file_paths: &[String],
) -> (String, Option<String>) {
    if symbols.is_empty() && file_paths.is_empty() {
        return (task.to_string(), None);
    }

    let mut patterns = Vec::new();
    let mut replacements = Vec::new();

    for path in file_paths {
        if path.len() > 3 {
            patterns.push(path.clone());
            replacements.push("<FILE:Path>".to_string());
            if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
                if name.len() > 3 && !patterns.contains(&name.to_string()) {
                    patterns.push(name.to_string());
                    replacements.push("<FILE:Path>".to_string());
                }
            }
        }
    }

    for sym in symbols {
        if sym.len() > 2 && !patterns.contains(sym) {
            patterns.push(sym.clone());
            replacements.push("<SYMBOL:Name>".to_string());
        }
    }

    if patterns.is_empty() {
        return (task.to_string(), None);
    }

    let Ok(ac) = AhoCorasick::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .ascii_case_insensitive(true)
        .build(&patterns)
    else {
        return (task.to_string(), None);
    };

    let mut matches = Vec::new();
    for mat in ac.find_iter(task) {
        matches.push(mat);
    }

    if matches.is_empty() {
        return (task.to_string(), None);
    }

    let first_match = &matches[0];
    let matched_entity = task[first_match.start()..first_match.end()].to_string();

    let mut masked = String::new();
    let mut last_end = 0;

    for mat in matches {
        if mat.start() >= last_end {
            masked.push_str(&task[last_end..mat.start()]);
            masked.push_str(&replacements[mat.pattern().as_usize()]);
            last_end = mat.end();
        }
    }
    if last_end < task.len() {
        masked.push_str(&task[last_end..]);
    }

    (masked, Some(matched_entity))
}

pub fn route_intent(task: &str, recipes: &[Recipe]) -> RouteDecision {
    route_intent_with_entities(task, recipes, &[], &[]).0
}

pub fn route_intent_with_entities(
    task: &str,
    recipes: &[Recipe],
    symbols: &[String],
    file_paths: &[String],
) -> (RouteDecision, Option<String>) {
    let (masked_task, focus) = mask_entities(task, symbols, file_paths);
    let task_lower = masked_task.to_lowercase();

    // Stage 1: General Specificity-based Intent Scoring
    static STAGE1_RULES: OnceLock<Vec<IntentRule>> = OnceLock::new();
    let rules = STAGE1_RULES.get_or_init(|| {
        vec![
            // 1. Failure vocabulary x Build artifact vocabulary
            IntentRule {
                pattern: Regex::new(r"\b(build|compile|compil\w*|compiler|compilation|syntax error|type error|link\w*|linker|linking|rustc|cargo|dotnet|nuget|msbuild|publish\w*|docker image|borrow\w*|contracts|binaries|artifact|package restore)\b.*\b(fail\w*|broken|broke|error\w*|red|crash\w*|complains?|breaks?|stopped|disappeared|hangs?|unhappy|refuses?|mismatch\w*|regressions?|squiggles|exits?|code \d+|stops at|cannot|can't|won't|nothing|dies|died|dead)\b").unwrap(),
                target: "diagnose-build",
                weight: 10.0,
                comment: "Build toolchain or compiler artifact paired with failure expression",
            },
            IntentRule {
                pattern: Regex::new(r"\b(fail\w*|broken|broke|error\w*|red|crash\w*|complains?|breaks?|stopped|disappeared|hangs?|unhappy|refuses?|mismatch\w*|regressions?|squiggles|exits?|code \d+|stops at|cannot|can't|won't|nothing|dies|died|dead)\b.*\b(build|compile|compil\w*|compiler|compilation|syntax error|type error|link\w*|linker|linking|rustc|cargo|dotnet|nuget|msbuild|publish\w*|docker image|borrow\w*|contracts|binaries|artifact|package restore)\b").unwrap(),
                target: "diagnose-build",
                weight: 10.0,
                comment: "Failure expression paired with build toolchain or compiler artifact",
            },
            IntentRule {
                pattern: Regex::new(r"\b(syntax error|type error|linker error|linking error|lifetime error|error cs\d+|ts\d+ errors?)\b").unwrap(),
                target: "diagnose-build",
                weight: 10.0,
                comment: "Standard compiler and language tool diagnostic errors",
            },
            IntentRule {
                pattern: Regex::new(r"\b(cannot link|link fails?|linking fails?|publish fails?|publish step|stage.*dies)\b").unwrap(),
                target: "diagnose-build",
                weight: 10.0,
                comment: "Direct link or publish failure expressions",
            },

            // 2. Failure vocabulary x Test & CI vocabulary
            IntentRule {
                pattern: Regex::new(r"\b(test|tests|spec|specs|suite|assertion|assertions|runner|xunit|nunit|pytest|jest|ci\b|pipeline|workflow|checks?|nightly|explorer)\b.*\b(fail|broken|broke|error|red|crash|complains?|breaks?|stopped|disappeared|hangs|unhappy|refuses|mismatch|regressions?|exits?|code \d+|cannot|can't|won't|flaky|intermittent)\b").unwrap(),
                target: "diagnose-tests",
                weight: 10.0,
                comment: "Test suite or CI indicator paired with failure expression",
            },
            IntentRule {
                pattern: Regex::new(r"\b(fail|broken|broke|error|red|crash|complains?|breaks?|stopped|disappeared|hangs|unhappy|refuses|mismatch|regressions?|exits?|code \d+|cannot|can't|won't|flaky|intermittent)\b.*\b(test|tests|spec|specs|suite|assertion|assertions|runner|xunit|nunit|pytest|jest|ci\b|pipeline|workflow|checks?|nightly|explorer)\b").unwrap(),
                target: "diagnose-tests",
                weight: 10.0,
                comment: "Failure expression paired with test suite or CI indicator",
            },
            IntentRule {
                pattern: Regex::new(r"\b(assertion|assert)\b.*\b(failure|failed|mismatch|error|flaky)\b").unwrap(),
                target: "diagnose-tests",
                weight: 10.0,
                comment: "Direct assertion or test case failure phrase",
            },
            IntentRule {
                pattern: Regex::new(r"\b(expected \d{3}.*got \d{3}|status code mismatch|http status.*mismatch)\b").unwrap(),
                target: "diagnose-tests",
                weight: 10.0,
                comment: "HTTP assertion and status code mismatch",
            },

            // 3. Newcomer & Project Onboarding
            IntentRule {
                pattern: Regex::new(r"\b(new|joined|first|starter|starting)\b.*\b(here|codebase|project|repo|repository|team|hire|contributor|comer|system)\b").unwrap(),
                target: "onboard",
                weight: 10.0,
                comment: "New contributor joined or exploring repository for first time",
            },
            IntentRule {
                pattern: Regex::new(r"\b(where|how)\b.*\b(start|begin|run them)\b").unwrap(),
                target: "onboard",
                weight: 9.0,
                comment: "Questions on orientation or where to begin",
            },
            IntentRule {
                pattern: Regex::new(r"\b(start|begin)\b.*\b(reading|contribute|guide|locally)\b").unwrap(),
                target: "onboard",
                weight: 9.0,
                comment: "Starting guides for contributors",
            },
            IntentRule {
                pattern: Regex::new(r"\b(walkthrough|orientation|onboard|onboarding|(get|getting)\s+started)\b").unwrap(),
                target: "onboard",
                weight: 9.0,
                comment: "Explicit onboarding vocabulary",
            },
            IntentRule {
                pattern: Regex::new(r"\b(walk\b.*\bthrough|explain\b.*\b(repo|repository|system)|tour of)\b").unwrap(),
                target: "onboard",
                weight: 9.0,
                comment: "Repository tour and overview requests",
            },

            // 4. Dependencies, Call Graph & Impact Analysis
            IntentRule {
                pattern: Regex::new(r"\b(who|what|which|everything|all)\b.*\b(calls|uses|depends|depend|consumed|consumes|references?|dependents?|affected|break|breaks?|fails)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Inquiries into downstream dependents and callers",
            },
            IntentRule {
                pattern: Regex::new(r"\b(consequences?|blast radius|impact)\b.*\b(of|from|changing|renaming|removing|deleting)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Impact and blast radius inquiries",
            },
            IntentRule {
                pattern: Regex::new(r"\b(blast radius|ripple|cascading|fallout)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Ripple and fallout inquiries",
            },
            IntentRule {
                pattern: Regex::new(r"\b(safe|ok)\b.*\b(delete|remove|rename|change)\b").unwrap(),
                target: "impact",
                weight: 9.0,
                comment: "Safety of refactoring or removing symbols",
            },
            IntentRule {
                pattern: Regex::new(r"\b(break|breaks|breaking)\b.*\b(anything|anywhere|code|downstream|callers?|tests?)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Inquiries about breaking changes",
            },
            IntentRule {
                pattern: Regex::new(r"\b(going to|will|would)\b.*\b(break|affect|impact)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Future consequence inquiries",
            },
            IntentRule {
                pattern: Regex::new(r"\b(references?|calls?|usages?)\b.*\b(of|to|by)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Direct references query",
            },
            IntentRule {
                pattern: Regex::new(r"\b(dependents?|callers?|usages?)\s+of\b").unwrap(),
                target: "impact",
                weight: 9.0,
                comment: "Direct dependents query",
            },
            IntentRule {
                pattern: Regex::new(r"\b(all references?|who consumes|who references|all usages?)\b").unwrap(),
                target: "impact",
                weight: 10.0,
                comment: "Comprehensive usage queries across codebase",
            },

            // 5. External Research & Documentation
            IntentRule {
                pattern: Regex::new(r"\b(documentation|docs|articles?|guidance|specifications?|standards?)\b.*\b(about|on|for|regarding|with)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Inquiries regarding documentation or standards",
            },
            IntentRule {
                pattern: Regex::new(r"\b(industry|standard|recommended|canonical|idiomatic|best)\s+(approach|way|pattern|practice|practices|guideline|convention)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Industry standards and design conventions",
            },
            IntentRule {
                pattern: Regex::new(r"\bhow\s+do\b.*\b(others?|other projects|community|teams?)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Inquiries into external/community patterns",
            },
            IntentRule {
                pattern: Regex::new(r"\b(compare|comparing|comparison|difference between|tradeoffs?)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Comparative analysis between technologies",
            },
            IntentRule {
                pattern: Regex::new(r"\bbenchmark\b.*\b(comparing|comparison|vs)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Benchmark comparison inquiries",
            },
            IntentRule {
                pattern: Regex::new(r"\bknown\b.*\b(bug|bugs|issue|issues|defect|defects|limitation|limitations)\b").unwrap(),
                target: "research",
                weight: 9.0,
                comment: "Upstream defect investigations",
            },
            IntentRule {
                pattern: Regex::new(r"\bresearch\b").unwrap(),
                target: "research",
                weight: 4.0,
                comment: "Explicit research verb",
            },

            // 6. Git Review (strictly requires git noun)
            IntentRule {
                pattern: Regex::new(r"\b(review|summarize|inspect|look over)\b.*\b(diff|staged|commit|commits|uncommitted|git changes?|working tree)\b").unwrap(),
                target: "git-review",
                weight: 10.0,
                comment: "Review operation paired with git working state",
            },
            IntentRule {
                pattern: Regex::new(r"\b(diff|staged|commit|commits|uncommitted|git changes?|working tree)\b.*\b(review|summarize|inspect|look over)\b").unwrap(),
                target: "git-review",
                weight: 10.0,
                comment: "Git working state paired with review operation",
            },
            IntentRule {
                pattern: Regex::new(r"\b(git diff|uncommitted changes)\b").unwrap(),
                target: "git-review",
                weight: 8.0,
                comment: "Direct git change expressions",
            },
            IntentRule {
                pattern: Regex::new(r"\bstaged\b.*\b(changes?|edits?|diff)\b").unwrap(),
                target: "git-review",
                weight: 8.0,
                comment: "Staged change expressions",
            },

            // 7. Explore (strictly requires repo-level nouns)
            IntentRule {
                pattern: Regex::new(r"\b(explore|overview|structure|architecture|organization|components|modules|tour)\b.*\b(codebase|repo|repository|architecture|crates?|system)\b").unwrap(),
                target: "explore",
                weight: 10.0,
                comment: "Exploration verb paired with repo-level noun",
            },
            IntentRule {
                pattern: Regex::new(r"\b(codebase|repo|repository|architecture|crates?|system)\b.*\b(explore|overview|structure|architecture|organization|components|modules|tour)\b").unwrap(),
                target: "explore",
                weight: 10.0,
                comment: "Repo-level noun paired with exploration verb",
            },
            IntentRule {
                pattern: Regex::new(r"\b(code map|repo map|project structure|directory layout)\b").unwrap(),
                target: "explore",
                weight: 8.0,
                comment: "Structural map requests",
            },

            // 8. Find (locating code elements, definitions, implementations)
            IntentRule {
                pattern: Regex::new(r"\b(locate|find|show|point\b.*\bat)\b.*\b(code|function|method|class|struct|implementation|definition|crate|selection)\b").unwrap(),
                target: "find",
                weight: 9.0,
                comment: "Direct requests to locate code constructs",
            },
            IntentRule {
                pattern: Regex::new(r"\b(definition|implementation|structure)\s+of\b").unwrap(),
                target: "find",
                weight: 8.0,
                comment: "Structure or definition requests",
            },
            IntentRule {
                pattern: Regex::new(r"\bwhere\b.*\b(implemented|defined|located|calculated|computed|declared|handled|stored)\b").unwrap(),
                target: "find",
                weight: 9.0,
                comment: "Location queries for specific features or implementations",
            },
            IntentRule {
                pattern: Regex::new(r"\b(where\b.*\bcompute|(which|who)\b.*\bowns?)\b").unwrap(),
                target: "find",
                weight: 8.0,
                comment: "Location queries for specific features",
            },
            IntentRule {
                pattern: Regex::new(r"\b(find|locate)\b").unwrap(),
                target: "find",
                weight: 4.0,
                comment: "Single search verb",
            },
        ]
    });

    let mut scores: HashMap<&'static str, f64> = HashMap::new();
    for rule in rules {
        if rule.pattern.is_match(&task_lower) {
            *scores.entry(rule.target).or_default() += rule.weight;
        }
    }

    // Contextual combination rules:
    // 1. Failure indicators paired with build or test nouns
    static FAILURE_RE: OnceLock<Regex> = OnceLock::new();
    let failure_re = FAILURE_RE.get_or_init(|| {
        Regex::new(r"\b(fail|failing|failed|failure|failures|broken|broke|error|errors|red|crash|crashes|crashed|complains?|breaks|stopped|disappeared|hangs|unhappy|refuses|mismatch|regressions?|squiggles|exit \d+|status code|stops at|cannot|can't|won't|flaky|intermittent|dies|died|dead|nothing)\b").unwrap()
    });
    let has_failure = failure_re.is_match(&task_lower);

    static BUILD_NOUN_RE: OnceLock<Regex> = OnceLock::new();
    let build_noun_re = BUILD_NOUN_RE.get_or_init(|| {
        Regex::new(r"\b(build|compile|compil|compiler|compilation|syntax|type|link|links|linker|linking|rustc|cargo|dotnet|nuget|msbuild|publish|publishing|docker|borrow|contracts|binaries|artifact)\b").unwrap()
    });
    let has_build_noun = build_noun_re.is_match(&task_lower);

    static TEST_NOUN_RE: OnceLock<Regex> = OnceLock::new();
    let test_noun_re = TEST_NOUN_RE.get_or_init(|| {
        Regex::new(r"\b(test|tests|spec|specs|suite|assertion|assertions|runner|xunit|nunit|pytest|jest|ci\b|pipeline|workflow|checks?|nightly|explorer)\b").unwrap()
    });
    let has_test_noun = test_noun_re.is_match(&task_lower);

    if has_failure && has_build_noun {
        *scores.entry("diagnose-build").or_default() += 6.0;
    }
    if has_failure && has_test_noun {
        *scores.entry("diagnose-tests").or_default() += 6.0;
    }

    // 2. Code Identifier presence (CamelCase, snake_case, dotted, kebab-case) without failure favors find/impact
    let has_id = has_code_identifier(task);
    if has_id && !has_failure {
        let has_impact_indicator = scores.contains_key("impact")
            || task_lower.contains("break")
            || task_lower.contains("reference")
            || task_lower.contains("caller")
            || task_lower.contains("depend")
            || task_lower.contains("impact");
        if has_impact_indicator {
            *scores.entry("impact").or_default() += 8.0;
        } else {
            *scores.entry("find").or_default() += 5.0;
        }
    }

    // Select winning recipe from available recipes
    let mut candidate_scores: Vec<(&Recipe, f64)> = recipes
        .iter()
        .filter_map(|r| scores.get(r.name.as_str()).map(|&score| (r, score)))
        .collect();

    candidate_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    if let Some(&(best_recipe, best_score)) = candidate_scores.first() {
        let runner_up_score = candidate_scores.get(1).map(|c| c.1).unwrap_or(0.0);
        if best_score >= 4.0 && (best_score > runner_up_score || candidate_scores.len() == 1) {
            return (
                RouteDecision::Selected {
                    recipe: best_recipe.clone(),
                    confidence: 0.95,
                },
                focus,
            );
        }
    }

    // Stage 2: BM25 kNN fallback over all recipe exemplars and descriptions
    let query_terms: Vec<String> = tokenize_bm25(&task_lower);
    if query_terms.is_empty() {
        return (
            RouteDecision::Ambiguous {
                top_candidates: default_top_candidates(recipes),
            },
            focus,
        );
    }

    let mut total_docs = 0usize;
    let mut doc_term_counts: Vec<(usize, HashMap<String, usize>, usize)> = Vec::new();
    let mut doc_freqs: HashMap<String, usize> = HashMap::new();
    let mut total_length = 0usize;

    for (r_idx, recipe) in recipes.iter().enumerate() {
        // Index exemplars
        for exemplar in &recipe.exemplars {
            let terms = tokenize_bm25(exemplar);
            if terms.is_empty() {
                continue;
            }
            total_docs += 1;
            total_length += terms.len();
            let mut tf = HashMap::new();
            let mut unique_in_doc = HashSet::new();
            for t in &terms {
                *tf.entry(t.clone()).or_insert(0) += 1;
                unique_in_doc.insert(t.clone());
            }
            for u in unique_in_doc {
                *doc_freqs.entry(u).or_insert(0) += 1;
            }
            doc_term_counts.push((r_idx, tf, terms.len()));
        }
        // Index description
        let desc_terms = tokenize_bm25(&recipe.description);
        if !desc_terms.is_empty() {
            total_docs += 1;
            total_length += desc_terms.len();
            let mut tf = HashMap::new();
            let mut unique_in_doc = HashSet::new();
            for t in &desc_terms {
                *tf.entry(t.clone()).or_insert(0) += 1;
                unique_in_doc.insert(t.clone());
            }
            for u in unique_in_doc {
                *doc_freqs.entry(u).or_insert(0) += 1;
            }
            doc_term_counts.push((r_idx, tf, desc_terms.len()));
        }
        // Index recipe name
        let name_terms = tokenize_bm25(&recipe.name);
        if !name_terms.is_empty() {
            total_docs += 1;
            total_length += name_terms.len();
            let mut tf = HashMap::new();
            let mut unique_in_doc = HashSet::new();
            for t in &name_terms {
                *tf.entry(t.clone()).or_insert(0) += 1;
                unique_in_doc.insert(t.clone());
            }
            for u in unique_in_doc {
                *doc_freqs.entry(u).or_insert(0) += 1;
            }
            doc_term_counts.push((r_idx, tf, name_terms.len()));
        }
    }

    if total_docs == 0 {
        return (
            RouteDecision::Ambiguous {
                top_candidates: default_top_candidates(recipes),
            },
            focus,
        );
    }

    let avgdl = total_length as f64 / total_docs as f64;
    let k1 = 1.2f64;
    let b = 0.75f64;

    let mut recipe_exemplar_scores: HashMap<usize, Vec<f64>> = HashMap::new();

    for &(r_idx, ref tf, doc_len) in &doc_term_counts {
        let mut doc_score = 0.0f64;
        let dl_norm = 1.0 - b + b * (doc_len as f64 / avgdl);

        for q in &query_terms {
            if let Some(&freq) = tf.get(q) {
                let df = doc_freqs.get(q).copied().unwrap_or(1);
                let idf = ((total_docs as f64 - df as f64 + 0.5) / (df as f64 + 0.5) + 1.0).ln();
                let tf_norm = (freq as f64 * (k1 + 1.0)) / (freq as f64 + k1 * dl_norm);
                doc_score += idf * tf_norm;
            }
        }

        if doc_score > 0.0 {
            recipe_exemplar_scores
                .entry(r_idx)
                .or_default()
                .push(doc_score);
        }
    }

    let mut scored_recipes: Vec<(&Recipe, f64)> = Vec::new();
    for (r_idx, recipe) in recipes.iter().enumerate() {
        let bm25_score = if let Some(mut r_scores) = recipe_exemplar_scores.remove(&r_idx) {
            r_scores.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let s1 = r_scores.first().copied().unwrap_or(0.0);
            let s2 = r_scores.get(1).copied().unwrap_or(0.0);
            let s3 = r_scores.get(2).copied().unwrap_or(0.0);
            s1 + 0.4 * s2 + 0.2 * s3
        } else {
            0.0
        };
        // Blend in rule-based candidate score if available
        let rule_score = scores.get(recipe.name.as_str()).copied().unwrap_or(0.0);
        let combined_score = rule_score + bm25_score * 2.0;
        scored_recipes.push((recipe, combined_score));
    }

    scored_recipes.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let top1 = scored_recipes.first().copied();
    let top2 = scored_recipes.get(1).copied();

    match (top1, top2) {
        (Some((r1, s1)), Some((r2, s2))) if s1 > 0.0 => {
            let margin = s1 - s2;
            let ratio = if s2 > 0.0 { s1 / s2 } else { 2.0 };
            if ratio >= 1.20 || margin >= 0.5 {
                let conf = (s1 / (s1 + s2)).min(0.95);
                (
                    RouteDecision::Selected {
                        recipe: r1.clone(),
                        confidence: conf,
                    },
                    focus,
                )
            } else {
                let candidates = vec![
                    (r1.name.clone(), r1.description.clone(), s1),
                    (r2.name.clone(), r2.description.clone(), s2),
                ];
                (
                    RouteDecision::Ambiguous {
                        top_candidates: candidates,
                    },
                    focus,
                )
            }
        }
        (Some((r1, s1)), None) if s1 > 0.0 => (
            RouteDecision::Selected {
                recipe: r1.clone(),
                confidence: 0.90,
            },
            focus,
        ),
        _ => (
            RouteDecision::Ambiguous {
                top_candidates: default_top_candidates(recipes),
            },
            focus,
        ),
    }
}

fn stem_bm25(s: &str) -> String {
    let mut w = s.to_string();
    if w.ends_with("ing") && w.len() > 5 {
        w.truncate(w.len() - 3);
    } else if (w.ends_with("ed") || w.ends_with("es")) && w.len() > 4 {
        w.truncate(w.len() - 2);
    } else if w.ends_with('s') && !w.ends_with("ss") && w.len() > 3 {
        w.truncate(w.len() - 1);
    }
    if w.ends_with("tion") && w.len() > 6 {
        w.truncate(w.len() - 4);
    } else if w.ends_with("tions") && w.len() > 7 {
        w.truncate(w.len() - 5);
    }
    w
}

fn tokenize_bm25(text: &str) -> Vec<String> {
    const STOP_WORDS: &[&str] = &[
        "the", "a", "an", "in", "on", "at", "is", "are", "was", "were", "to", "of", "for", "with",
        "by", "and", "or", "but", "that", "this", "it", "as", "be", "from", "has", "have", "had",
        "which", "their", "will", "can", "they", "my", "me", "i", "we", "our", "you", "your",
        "what", "how", "why", "who", "all", "any", "some", "into", "over", "under", "about",
    ];
    // Arabic text is normalized first (diacritics, alef/yeh/teh-marbuta forms, digits); Arabic
    // words then use the light stemmer and Arabic stopwords. English words are unchanged.
    let normalized;
    let text = if scout_core::text::has_arabic(text) {
        normalized = scout_core::text::normalize_arabic(text);
        normalized.as_str()
    } else {
        text
    };
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '/')
        .filter_map(|w| {
            if scout_core::text::has_arabic(w) {
                if w.chars().count() < 2 || scout_core::text::is_arabic_stopword(w) {
                    return None;
                }
                return Some(scout_core::text::light_stem(w));
            }
            if w.len() < 2 {
                return None;
            }
            let w = w.to_lowercase();
            (!STOP_WORDS.contains(&w.as_str())).then(|| stem_bm25(&w))
        })
        .collect()
}

fn has_code_identifier(task: &str) -> bool {
    const COMMON_HYPHENATED: &[&str] = &[
        "high-level",
        "low-level",
        "end-to-end",
        "step-by-step",
        "built-in",
        "real-time",
        "read-only",
        "well-known",
        "out-of-tree",
    ];
    task.split_whitespace().any(|w| {
        let clean = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
        if COMMON_HYPHENATED.contains(&clean.to_lowercase().as_str()) {
            return false;
        }
        let is_camel = clean.len() >= 3 && {
            let chars: Vec<char> = clean.chars().collect();
            chars.iter().any(|c| c.is_lowercase())
                && chars.iter().filter(|c| c.is_uppercase()).count() >= 2
        };
        let is_snake =
            clean.contains('_') && clean.split('_').filter(|p| !p.is_empty()).count() >= 2;
        let is_dotted =
            clean.contains('.') && clean.split('.').filter(|p| !p.is_empty()).count() >= 2;
        let is_kebab =
            clean.contains('-') && clean.split('-').filter(|p| !p.is_empty()).count() >= 2;
        is_camel || is_snake || is_dotted || is_kebab
    })
}

fn default_top_candidates(recipes: &[Recipe]) -> Vec<(String, String, f64)> {
    recipes
        .iter()
        .take(3)
        .map(|r| (r.name.clone(), r.description.clone(), 0.33))
        .collect()
}
