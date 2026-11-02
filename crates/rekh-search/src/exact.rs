use crate::lexical::ChunkHit;
use anyhow::Result;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::SearcherBuilder;
use rusqlite::Connection;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub fn is_exact_candidate(query: &str, force_regex: bool) -> bool {
    if force_regex {
        return true;
    }
    let q = query.trim();
    if q.contains('_') || q.contains("::") || q.contains('.') {
        return true;
    }
    // Single identifier token (alphanumeric + underscore)
    if !q.is_empty()
        && q.split_whitespace().count() == 1
        && q.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return true;
    }
    // Check for camelCase / PascalCase with transitions
    let chars: Vec<char> = q.chars().collect();
    for i in 0..chars.len().saturating_sub(1) {
        if chars[i].is_lowercase() && chars[i + 1].is_uppercase() {
            return true;
        }
    }
    false
}

/// Run ripgrep exact matching over workspace files.
pub fn search_exact(
    root: &Path,
    conn: &Connection,
    query_str: &str,
    force_regex: bool,
    limit: usize,
    candidate_hint: Option<&[String]>,
) -> Result<Vec<ChunkHit>> {
    search_exact_filtered(
        root,
        conn,
        query_str,
        force_regex,
        limit,
        candidate_hint,
        None,
    )
}

/// Run ripgrep exact matching over workspace files with optional file filter.
pub fn search_exact_filtered(
    root: &Path,
    conn: &Connection,
    query_str: &str,
    force_regex: bool,
    limit: usize,
    candidate_hint: Option<&[String]>,
    file_filter: Option<&std::collections::HashSet<std::path::PathBuf>>,
) -> Result<Vec<ChunkHit>> {
    let mut matcher_builder = RegexMatcherBuilder::new();
    // If query has no uppercase, search case-insensitively
    if !query_str.chars().any(|c| c.is_uppercase()) && !force_regex {
        matcher_builder.case_insensitive(true);
    }

    let pattern = if force_regex {
        query_str.to_string()
    } else {
        regex::escape(query_str.trim())
    };

    let matcher = match matcher_builder.build(&pattern) {
        Ok(m) => m,
        Err(_) => return Ok(Vec::new()),
    };

    // 1. Determine candidate files: filter via symbols/refs index and lexical hints
    let mut files = Vec::new();
    let q_trimmed = query_str.trim();

    if !force_regex {
        let mut candidate_set = std::collections::HashSet::new();
        if let Some(hints) = candidate_hint {
            for h in hints {
                candidate_set.insert(h.clone());
            }
        }
        if let Ok(mut sym_stmt) =
            conn.prepare_cached("SELECT DISTINCT path FROM symbols WHERE name = ?1")
        {
            if let Ok(rows) = sym_stmt.query_map([q_trimmed], |r| r.get::<_, String>(0)) {
                for p in rows.flatten() {
                    candidate_set.insert(p);
                }
            }
        }
        if let Ok(mut ref_stmt) =
            conn.prepare_cached("SELECT DISTINCT path FROM refs WHERE name = ?1")
        {
            if let Ok(rows) = ref_stmt.query_map([q_trimmed], |r| r.get::<_, String>(0)) {
                for p in rows.flatten() {
                    candidate_set.insert(p);
                }
            }
        }
        if !candidate_set.is_empty() {
            files.extend(candidate_set);
        }
    }

    // Fall back to all files if no candidate hints found or forced regex
    if files.is_empty() {
        let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            files.push(r?);
        }
    }

    // If file filter is supplied, restrict candidates to filtered set
    if let Some(filter) = file_filter {
        files.retain(|f| filter.contains(Path::new(f)) || filter.contains(&root.join(f)));
        for p in filter {
            let rel = p.strip_prefix(root).unwrap_or(p);
            let rel_str = rel.to_string_lossy().to_string();
            if !files.contains(&rel_str) && root.join(&rel_str).is_file() {
                files.push(rel_str);
            }
        }
    }

    if files.is_empty() {
        return Ok(Vec::new());
    }

    // 2. Search files: sequentially for small sets, parallel for large sets
    let mut file_matches: HashMap<String, Vec<u64>> = HashMap::new();
    if files.len() <= 12 {
        let mut searcher = SearcherBuilder::new().build();
        for rel_path in &files {
            let full_path = root.join(rel_path);
            let mut matched_lines = Vec::new();
            let _ = searcher.search_path(
                &matcher,
                &full_path,
                UTF8(|line_num, _line| {
                    matched_lines.push(line_num);
                    Ok(true)
                }),
            );
            if !matched_lines.is_empty() {
                file_matches.insert(rel_path.clone(), matched_lines);
            }
        }
    } else {
        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8);
        let chunk_size = files.len().div_ceil(num_threads);
        let chunks: Vec<_> = files.chunks(chunk_size.max(1)).collect();

        let partial_matches: Vec<HashMap<String, Vec<u64>>> = std::thread::scope(|s| {
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    let matcher_ref = &matcher;
                    let root_ref = root;
                    s.spawn(move || {
                        let mut searcher = SearcherBuilder::new().build();
                        let mut local_matches = HashMap::new();
                        for rel_path in chunk {
                            let full_path = root_ref.join(rel_path);
                            let mut matched_lines = Vec::new();
                            let _ = searcher.search_path(
                                matcher_ref,
                                &full_path,
                                UTF8(|line_num, _line| {
                                    matched_lines.push(line_num);
                                    Ok(true)
                                }),
                            );
                            if !matched_lines.is_empty() {
                                local_matches.insert(rel_path.clone(), matched_lines);
                            }
                        }
                        local_matches
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });

        for m in partial_matches {
            file_matches.extend(m);
        }
    }

    if file_matches.is_empty() {
        return Ok(Vec::new());
    }

    // 3. Only query symbols for files that actually had matches
    let mut symbols_by_path: HashMap<String, Vec<crate::lexical::SymbolMeta>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT name, kind, line_start, line_end, signature FROM symbols WHERE path = ?1 ORDER BY line_start",
        )?;
        for path in file_matches.keys() {
            let rows = stmt.query_map([path], |r| {
                Ok(crate::lexical::SymbolMeta {
                    name: r.get::<_, String>(0)?,
                    kind: r.get::<_, String>(1)?,
                    line_start: r.get::<_, i64>(2)? as u32,
                    line_end: r.get::<_, i64>(3)? as u32,
                    signature: r.get::<_, String>(4)?,
                })
            })?;
            for r in rows {
                symbols_by_path.entry(path.clone()).or_default().push(r?);
            }
        }
    }

    // Map matched lines to chunks
    let mut hits = Vec::new();
    for (rel_path, lines_matched) in file_matches {
        let full_path = root.join(&rel_path);
        let content = match fs::read_to_string(&full_path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let file_lines: Vec<&str> = content.lines().collect();

        if let Some(syms) = symbols_by_path.get(&rel_path) {
            for sym in syms {
                let count = lines_matched
                    .iter()
                    .filter(|&&l| l >= sym.line_start as u64 && l <= sym.line_end as u64)
                    .count();
                if count > 0 {
                    let s_idx = sym.line_start.saturating_sub(1) as usize;
                    let e_idx = (sym.line_end as usize).min(file_lines.len());
                    let chunk_lines = if s_idx < e_idx {
                        file_lines[s_idx..e_idx].join("\n")
                    } else {
                        file_lines.get(s_idx).copied().unwrap_or("").to_string()
                    };

                    hits.push(ChunkHit {
                        path: rel_path.clone(),
                        symbol: sym.name.clone(),
                        kind: sym.kind.clone(),
                        line_start: sym.line_start,
                        line_end: sym.line_end,
                        signature: sym.signature.clone(),
                        chunk_text: chunk_lines,
                        score: count as f64 * 10.0,
                        rank: 0,
                    });
                }
            }
        } else {
            // Whole file or first match chunk
            let first_line = lines_matched[0] as usize;
            let start = first_line.saturating_sub(30).max(1);
            let end = (first_line + 30).min(file_lines.len());
            let chunk_lines = file_lines[start.saturating_sub(1)..end].join("\n");

            hits.push(ChunkHit {
                path: rel_path.clone(),
                symbol: "".to_string(),
                kind: "file".to_string(),
                line_start: start as u32,
                line_end: end as u32,
                signature: "".to_string(),
                chunk_text: chunk_lines,
                score: lines_matched.len() as f64 * 10.0,
                rank: 0,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for (i, hit) in hits.iter_mut().enumerate() {
        hit.rank = i;
    }
    hits.truncate(limit * 2);

    Ok(hits)
}
