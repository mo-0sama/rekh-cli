//! Generic compression for tool output nobody wrote a parser for.
//!
//! Pipeline: clean ANSI → collapse repeated lines → Drain templates → score
//! (error-like lines and the tail matter most) → pack under the budget → render in
//! original order with markers for what was dropped.
//!
//! Unified diffs are scored by structure instead (see [`diff_signal_level`]): the code inside a
//! diff mentions "error" all the time and that must not outrank the file headers.

use crate::budget::Candidate;
use crate::drain::Drain;
use crate::{ansi, tokens};
use regex::Regex;
use std::sync::OnceLock;

const TAIL_LINES: usize = 12;

#[derive(Debug, Clone)]
pub struct Compressed {
    pub text: String,
    pub raw_tokens: usize,
    pub tokens: usize,
}

pub fn compress(text: &str, budget: usize) -> Compressed {
    let clean = ansi::clean(text);
    let raw_tokens = tokens::count(&clean);
    let collapsed = collapse_repeats(&clean);
    let collapsed_tokens = tokens::count(&collapsed);
    if collapsed_tokens <= budget {
        return Compressed {
            text: collapsed,
            raw_tokens,
            tokens: collapsed_tokens,
        };
    }

    let lines: Vec<&str> = collapsed.lines().filter(|l| !l.trim().is_empty()).collect();
    let diff_mode = lines.iter().any(|l| is_diff_file_header(l));
    let level_of = |line: &str| {
        if diff_mode {
            diff_signal_level(line)
        } else {
            signal_level(line)
        }
    };

    // (position in original output, rendered text, score)
    let mut pieces: Vec<(usize, String, f32)> = Vec::new();
    // One Drain per signal level: in a shared one an `[ERR]` line merges into the `[INF]`
    // template of the same shape and its level becomes a wildcard.
    let mut drains = [Drain::new(0.5), Drain::new(0.5), Drain::new(0.5)];
    for (i, line) in lines.iter().enumerate() {
        if diff_mode && is_diff_file_header(line) {
            // Drain would merge every header into one `diff --git a/<*> b/<*>` example and
            // lose the file names, which are the point of a diff overview. Keep each one.
            pieces.push((i, line.trim_end().to_string(), LEVEL_SCORE[2]));
            continue;
        }
        drains[level_of(line) as usize].add(i, line);
    }

    let tail_start = lines.len().saturating_sub(TAIL_LINES);
    for (level, drain) in drains.iter().enumerate() {
        for c in drain.clusters() {
            if c.count == 1 && c.first_line >= tail_start {
                continue; // the tail renders it verbatim
            }
            let text = match (c.count, level) {
                (1, _) => c.example.clone(),
                (n, 0) => format!("{}  (×{n})", c.template_text()),
                (n, _) => format!("{}  (×{n} similar)", c.example),
            };
            // Frequency adds only a little: a million INFO lines are still noise.
            let score = LEVEL_SCORE[level] + 0.25 * (c.count as f32).ln();
            pieces.push((c.first_line, text, score));
        }
    }
    for (i, line) in lines.iter().enumerate().skip(tail_start) {
        if diff_mode && is_diff_file_header(line) {
            continue; // already kept as its own piece
        }
        let recency = (i - tail_start) as f32 / TAIL_LINES as f32;
        let score = LEVEL_SCORE[level_of(line) as usize].max(3.0 + recency);
        pieces.push((i, line.trim_end().to_string(), score));
    }

    // Reserve room for the footer; each piece pays for its newline and a possible gap marker.
    let usable = budget.saturating_sub(16);
    let cands: Vec<Candidate> = pieces
        .iter()
        .map(|(_, text, score)| Candidate {
            tokens: tokens::count(text) + 2,
            score: *score,
            pinned: false,
        })
        .collect();
    let texts: Vec<&str> = pieces.iter().map(|(_, t, _)| t.as_str()).collect();
    let keep = crate::celf::select_diverse(&cands, &texts, usable);

    let mut kept: Vec<&(usize, String, f32)> = pieces
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(p, _)| p)
        .collect();
    kept.sort_by_key(|p| p.0);

    // Per-piece counts are an upper bound in practice, but verify and trim if not.
    loop {
        let text = render(&kept, lines.len());
        let n = tokens::count(&text);
        if n <= budget || kept.is_empty() {
            return Compressed {
                text,
                raw_tokens,
                tokens: n,
            };
        }
        let weakest = kept
            .iter()
            .enumerate()
            .min_by(|a, b| a.1 .2.total_cmp(&b.1 .2))
            .map(|(i, _)| i)
            .unwrap();
        kept.remove(weakest);
    }
}

fn render(kept: &[&(usize, String, f32)], total_lines: usize) -> String {
    let mut out = String::new();
    let mut last = None;
    for (pos, text, _) in kept {
        if matches!(last, Some(prev) if *pos > prev + 1) {
            out.push_str("…\n");
        }
        out.push_str(text);
        out.push('\n');
        last = Some(*pos);
    }
    out.push_str(&format!(
        "[scout: {} of {total_lines} lines shown, rest templated or elided]",
        kept.len()
    ));
    out
}

/// Consecutive identical lines become one line with a repeat count.
pub fn collapse_repeats(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut prev: Option<&str> = None;
    let mut run = 0usize;
    let flush = |out: &mut Vec<String>, line: &str, run: usize| {
        out.push(if run > 1 {
            format!("{line}  (×{run})")
        } else {
            line.to_string()
        });
    };
    for line in text.lines() {
        if Some(line) == prev {
            run += 1;
            continue;
        }
        if let Some(p) = prev {
            flush(&mut out, p, run);
        }
        prev = Some(line);
        run = 1;
    }
    if let Some(p) = prev {
        flush(&mut out, p, run);
    }
    out.join("\n")
}

/// Score by signal level: 0 noise, 1 mentions trouble, 2 explicitly reports it.
const LEVEL_SCORE: [f32; 3] = [1.0, 5.0, 20.0];

/// `diff --git a/x b/x`: the start of one file's section in a unified diff.
fn is_diff_file_header(line: &str) -> bool {
    line.starts_with("diff --git ")
}

/// Signal level for lines of a unified diff: file headers 2, hunk headers 1, everything else 0.
/// The body lines are source code, so "error" in them says nothing about the diff itself.
pub fn diff_signal_level(line: &str) -> u8 {
    if is_diff_file_header(line) {
        2
    } else if line.starts_with("@@ ") {
        1
    } else {
        0
    }
}

/// 2 for explicit error reports (`[ERR]`, `error:`, `panicked at`, `ERROR`), 1 for lines
/// that merely mention trouble (`Status IN ('Failed')`), 0 otherwise.
pub fn signal_level(line: &str) -> u8 {
    static STRONG: OnceLock<Regex> = OnceLock::new();
    static WEAK: OnceLock<Regex> = OnceLock::new();
    let strong = STRONG.get_or_init(|| {
        Regex::new(
            r"\b(ERROR|FATAL|CRITICAL|PANIC)\b|\[(ERR|FTL|CRIT|ERROR|FATAL)\]|(?i:\b(error|fatal|panic|exception)(\[\w+\])?:\s|panicked at|^traceback \(most recent call last\))",
        )
        .unwrap()
    });
    let weak = WEAK.get_or_init(|| {
        Regex::new(r"(?i)\b(error|err|fail(ed|ure|s)?|panic(ked)?|exception|fatal|traceback|assert(ion)?|denied|refused|timeout|timed out|cannot|unable)\b|^diff\s+--git\b").expect("valid regex literal")
    });
    if strong.is_match(line) {
        2
    } else if weak.is_match(line) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_input_passes_through() {
        let c = compress("one\ntwo", 100);
        assert_eq!(c.text, "one\ntwo");
    }

    #[test]
    fn grades_signal_levels() {
        assert_eq!(
            signal_level("2026-10-25 03:13 +03:00 [ERR] Failed to create worktree"),
            2
        );
        assert_eq!(signal_level("error: could not compile `demo`"), 2);
        assert_eq!(signal_level("WHERE status IN ('Failed', 'Running')"), 1);
        assert_eq!(signal_level("GET /health 200"), 0);
    }

    #[test]
    fn explicit_errors_survive_a_flood_of_noisy_mentions() {
        let mut log = String::new();
        for i in 0..5000 {
            log.push_str(&format!(
                "{i} [INF] SELECT * FROM runs WHERE status IN ('Failed') LIMIT {i}\n"
            ));
            log.push_str(&format!("{i} [INF] request {i} served in {i}ms\n"));
        }
        log.push_str("99 [ERR] Failed to create worktree: fatal: invalid reference: main\n");
        log.push_str(&"tail line\n".repeat(20));
        let c = compress(&log, 200);
        assert!(
            c.text.contains("[ERR] Failed to create worktree"),
            "{}",
            c.text
        );
    }

    #[test]
    fn diff_file_headers_outrank_error_words_in_code() {
        // 40 files, each changing code that is full of the word "error".
        let mut diff = String::new();
        for f in 0..40 {
            diff.push_str(&format!("diff --git a/src/file{f}.rs b/src/file{f}.rs\n"));
            diff.push_str(&format!(
                "index 1111111..2222222 100644\n--- a/src/file{f}.rs\n+++ b/src/file{f}.rs\n"
            ));
            diff.push_str(&format!("@@ -1,4 +1,6 @@ fn handler_{f}()\n"));
            for i in 0..30 {
                diff.push_str(&format!(
                    "+    return Err(anyhow!(\"error: cannot parse {f} {i}\"));\n"
                ));
                diff.push_str(&format!(
                    "-    panic!(\"fatal error in module {f} line {i}\");\n"
                ));
            }
        }
        let c = compress(&diff, 1500);
        assert!(c.tokens <= 1500, "tokens {}", c.tokens);
        let headers = c
            .text
            .lines()
            .filter(|l| l.starts_with("diff --git "))
            .count();
        assert!(
            headers >= 20,
            "only {headers} of 40 file headers survived:\n{}",
            c.text
        );
        // each kept header is a real, distinct file (not a merged `(×n similar)` example)
        assert!(c.text.contains("diff --git a/src/file0.rs b/src/file0.rs"));
    }

    #[test]
    fn non_diff_output_is_unchanged_by_diff_mode() {
        let mut log = String::from("ERROR database connection refused\n");
        for i in 0..400 {
            log.push_str(&format!("INFO request {i} served in {}ms\n", i % 9));
        }
        assert!(!log.lines().any(is_diff_file_header));
        let c = compress(&log, 120);
        assert!(c.text.contains("connection refused"));
    }

    #[test]
    fn diff_levels() {
        assert_eq!(diff_signal_level("diff --git a/x b/x"), 2);
        assert_eq!(diff_signal_level("@@ -1,2 +1,2 @@"), 1);
        assert_eq!(diff_signal_level("+    return Err(\"error: boom\")"), 0);
    }

    #[test]
    fn collapses_repeats() {
        assert_eq!(collapse_repeats("a\na\na\nb"), "a  (×3)\nb");
    }

    #[test]
    fn large_log_fits_budget_and_keeps_errors() {
        let mut log = String::new();
        for i in 0..2000 {
            log.push_str(&format!(
                "INFO request {i} served in {}ms from cache shard {}\n",
                i % 50,
                i % 7
            ));
        }
        log.push_str("ERROR database connection refused at db.internal:5432\n");
        for i in 0..500 {
            log.push_str(&format!("DEBUG heartbeat {i}\n"));
        }
        let c = compress(&log, 300);
        assert!(c.tokens <= 300, "tokens {}", c.tokens);
        assert!(c.text.contains("connection refused"));
        assert!(c.raw_tokens > 10 * c.tokens);
    }
}
