use super::*;

// =========================================================================
// Channel 3: Scoped Receiver Member Typo Repair (Damerau-Levenshtein d <= 2)
// =========================================================================

/// Restricted Damerau-Levenshtein edit distance supporting insertions, deletions,
/// substitutions, and adjacent character transpositions.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut dp = vec![vec![0usize; n + 1]; m + 1];

    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, val) in dp[0].iter_mut().enumerate().take(n + 1) {
        *val = j;
    }

    for i in 1..=m {
        for j in 1..=n {
            let cost = if a_chars[i - 1] == b_chars[j - 1] {
                0
            } else {
                1
            };

            dp[i][j] = (dp[i - 1][j] + 1) // deletion
                .min(dp[i][j - 1] + 1) // insertion
                .min(dp[i - 1][j - 1] + cost); // substitution

            // Adjacent character transposition
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                dp[i][j] = dp[i][j].min(dp[i - 2][j - 2] + 1);
            }
        }
    }

    dp[m][n]
}

pub fn harvest_channel_3_typos(
    diagnostics: &[CompilerDiagnosticItem],
    conn: &Connection,
) -> Result<Vec<AppliedFix>> {
    let mut fixes = Vec::new();

    for diag in diagnostics {
        let Some(ref code) = diag.code else {
            continue;
        };
        let is_member_error = match code.as_str() {
            "E0599" | "E0609" => true,   // Rust method/field
            "TS2339" | "TS2551" => true, // TypeScript property
            "CS1061" => true,            // C# definition
            _ => false,
        };
        if !is_member_error {
            continue;
        }

        // Extract (wrong_name, receiver_type)
        let Some((wrong_name, receiver_type)) = extract_member_and_receiver(&diag.message) else {
            continue;
        };

        // Query member candidates from SQLite symbols table
        let mut stmt = conn.prepare(
            "SELECT name FROM symbols WHERE parent = ?1 AND kind IN ('function', 'field', 'method')",
        )?;
        let rows = stmt.query_map(rusqlite::params![receiver_type], |r| r.get::<_, String>(0))?;
        let candidates: HashSet<String> = rows.flatten().collect();

        if candidates.is_empty() {
            continue;
        }

        // Compute Damerau-Levenshtein distance with threshold min(2, len/3)
        let threshold = 2.min(wrong_name.len() / 3);
        if threshold == 0 {
            // Identifier too short (len < 3), skip to avoid false positives
            continue;
        }

        let mut best_match: Option<(String, usize)> = None;
        let mut tied = false;

        for cand in &candidates {
            let dist = damerau_levenshtein(&wrong_name, cand);
            if dist <= threshold {
                match best_match {
                    None => {
                        best_match = Some((cand.clone(), dist));
                        tied = false;
                    }
                    Some((_, best_dist)) if dist < best_dist => {
                        best_match = Some((cand.clone(), dist));
                        tied = false;
                    }
                    Some((_, best_dist)) if dist == best_dist => {
                        tied = true;
                    }
                    _ => {}
                }
            }
        }

        if tied || best_match.is_none() {
            continue;
        }

        let (fixed_name, distance) = best_match.unwrap();

        // Resolve exact byte span for the wrong identifier
        let target_content = fs::read_to_string(&diag.file).unwrap_or_default();
        let span = if let Some(s) = diag.byte_span {
            s
        } else if let (Some(l), Some(c)) = (diag.line, diag.col) {
            let offset = line_col_to_byte_offset(&target_content, l, c).unwrap_or(0);
            (
                offset,
                (offset + wrong_name.len()).min(target_content.len()),
            )
        } else {
            continue;
        };

        fixes.push(AppliedFix {
            file: diag.file.clone(),
            start_byte: span.0,
            end_byte: span.1,
            replacement: fixed_name.clone(),
            strategy: HealStrategy::ScopedMemberTypo {
                wrong_name,
                fixed_name,
                distance: distance as u8,
            },
            diagnostic_code: Some(code.clone()),
            description: Some(format!("Corrected typo on {receiver_type}")),
        });
    }

    Ok(fixes)
}

pub fn extract_member_and_receiver(msg: &str) -> Option<(String, String)> {
    static RE_RUST_METHOD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_RUST_FIELD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_TS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_method = RE_RUST_METHOD.get_or_init(|| {
        regex::Regex::new(r"no method named `([^`]+)` found for (?:struct|enum|type) `([^`]+)`")
            .expect("valid regex literal")
    });
    let re_field = RE_RUST_FIELD.get_or_init(|| {
        regex::Regex::new(r"no field `([^`]+)` on type `([^`]+)`").expect("valid regex literal")
    });
    let re_ts = RE_TS.get_or_init(|| {
        regex::Regex::new(r"Property '([^']+)' does not exist on type '([^']+)'")
            .expect("valid regex literal")
    });

    if let Some(c) = re_method.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }
    if let Some(c) = re_field.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }
    if let Some(c) = re_ts.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }

    None
}
