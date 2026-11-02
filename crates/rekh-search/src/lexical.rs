use crate::tokenizer::CodeTokenizer;
use anyhow::Result;
use scout_store::Store;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::*;
use tantivy::{DocAddress, Index, IndexReader, TantivyDocument};

#[derive(Debug, Clone)]
pub struct ChunkHit {
    pub path: String,
    pub symbol: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub chunk_text: String,
    pub score: f64,
    pub rank: usize,
}

#[derive(Debug, Clone)]
pub struct SymbolMeta {
    pub name: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
}

pub struct LexicalIndex {
    index: Index,
    reader: IndexReader,
    schema: Schema,
    f_path: Field,
    f_symbol: Field,
    f_body: Field,
    f_line_start: Field,
    f_line_end: Field,
    f_kind: Field,
    f_signature: Field,
    f_chunk: Field,
}

/// Bump when the tokenizer changes what it emits, so existing indexes are rebuilt.
const TOKENIZER_VERSION: &str = "2-unicode-arabic";

impl LexicalIndex {
    fn marker_path(root: &Path) -> std::path::PathBuf {
        scout_store::resolve_store_dir(root)
            .join("tantivy")
            .join("tokenizer.version")
    }

    /// True when the on-disk index was built by an older tokenizer (or never recorded one).
    pub fn tokenizer_stale(root: &Path) -> bool {
        fs::read_to_string(Self::marker_path(root))
            .map(|v| v.trim() != TOKENIZER_VERSION)
            .unwrap_or(true)
    }

    pub fn open_or_create(root: &Path) -> Result<Self> {
        let tantivy_dir = scout_store::resolve_store_dir(root).join("tantivy");
        fs::create_dir_all(&tantivy_dir)?;

        let mut schema_builder = Schema::builder();
        let text_options = TextOptions::default()
            .set_indexing_options(
                TextFieldIndexing::default()
                    .set_tokenizer("code")
                    .set_index_option(IndexRecordOption::WithFreqsAndPositions),
            )
            .set_stored();

        let f_path = schema_builder.add_text_field("path", text_options.clone());
        let f_symbol = schema_builder.add_text_field("symbol", text_options.clone());
        let f_body = schema_builder.add_text_field("body", text_options);
        let f_line_start = schema_builder.add_u64_field("line_start", STORED);
        let f_line_end = schema_builder.add_u64_field("line_end", STORED);
        let f_kind = schema_builder.add_text_field("kind", STORED);
        let f_signature = schema_builder.add_text_field("signature", STORED);
        let f_chunk = schema_builder.add_text_field("chunk", STORED);
        let schema = schema_builder.build();

        let mmap_dir = tantivy::directory::MmapDirectory::open(&tantivy_dir)?;
        let index = if tantivy::Index::exists(&mmap_dir)? {
            Index::open(mmap_dir)?
        } else {
            Index::create(mmap_dir, schema.clone(), tantivy::IndexSettings::default())?
        };

        index.tokenizers().register("code", CodeTokenizer);
        let reader = index.reader()?;

        Ok(Self {
            index,
            reader,
            schema,
            f_path,
            f_symbol,
            f_body,
            f_line_start,
            f_line_end,
            f_kind,
            f_signature,
            f_chunk,
        })
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Re-index all chunks into Tantivy.
    pub fn build_index(&self, store: &Store, root: &Path) -> Result<usize> {
        let mut writer = self.index.writer(30_000_000)?;
        writer.delete_all_documents()?;

        let conn = store.conn();

        // 1. Fetch symbols grouped by path
        let mut symbols_by_path: HashMap<String, Vec<SymbolMeta>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT path, name, kind, line_start, line_end, signature FROM symbols ORDER BY path, line_start",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(SymbolMeta {
                    name: r.get::<_, String>(1)?,
                    kind: r.get::<_, String>(2)?,
                    line_start: r.get::<_, i64>(3)? as u32,
                    line_end: r.get::<_, i64>(4)? as u32,
                    signature: r.get::<_, String>(5)?,
                })
            })?;
            let mut path_stmt =
                conn.prepare("SELECT path FROM symbols ORDER BY path, line_start")?;
            let paths = path_stmt.query_map([], |r| r.get::<_, String>(0))?;
            for (p, sym) in paths.zip(rows) {
                symbols_by_path.entry(p?).or_default().push(sym?);
            }
        }

        // 2. Fetch all tracked files
        let mut files = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                files.push(r?);
            }
        }

        let mut doc_count = 0;

        for rel_path in files {
            let full_path = root.join(&rel_path);
            let content = match fs::read_to_string(&full_path) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let lines: Vec<&str> = content.lines().collect();
            if lines.is_empty() {
                continue;
            }

            if let Some(syms) = symbols_by_path.get(&rel_path) {
                for sym in syms {
                    let s_idx = sym.line_start.saturating_sub(1) as usize;
                    let e_idx = (sym.line_end as usize).min(lines.len());
                    let chunk_lines = if s_idx < e_idx {
                        lines[s_idx..e_idx].join("\n")
                    } else {
                        lines.get(s_idx).copied().unwrap_or("").to_string()
                    };

                    let mut doc = TantivyDocument::default();
                    doc.add_text(self.f_path, &rel_path);
                    doc.add_text(self.f_symbol, &sym.name);
                    doc.add_text(self.f_body, &chunk_lines);
                    doc.add_u64(self.f_line_start, sym.line_start as u64);
                    doc.add_u64(self.f_line_end, sym.line_end as u64);
                    doc.add_text(self.f_kind, &sym.kind);
                    doc.add_text(self.f_signature, &sym.signature);
                    doc.add_text(self.f_chunk, &chunk_lines);

                    writer.add_document(doc)?;
                    doc_count += 1;
                }
            } else {
                // Sliding window of 60 lines with 15 line step
                let window_size = 60;
                let step = 45;
                let mut start = 0;
                while start < lines.len() {
                    let end = (start + window_size).min(lines.len());
                    let chunk_lines = lines[start..end].join("\n");

                    let mut doc = TantivyDocument::default();
                    doc.add_text(self.f_path, &rel_path);
                    doc.add_text(self.f_symbol, "");
                    doc.add_text(self.f_body, &chunk_lines);
                    doc.add_u64(self.f_line_start, (start + 1) as u64);
                    doc.add_u64(self.f_line_end, end as u64);
                    doc.add_text(self.f_kind, "file");
                    doc.add_text(self.f_signature, "");
                    doc.add_text(self.f_chunk, &chunk_lines);

                    writer.add_document(doc)?;
                    doc_count += 1;

                    if end >= lines.len() {
                        break;
                    }
                    start += step;
                }
            }
        }

        writer.commit()?;
        let _ = fs::write(Self::marker_path(root), TOKENIZER_VERSION);
        self.reader.reload()?;
        Ok(doc_count)
    }

    /// Search tantivy index with lexical BM25 matching.
    pub fn search(&self, query_str: &str, limit: usize) -> Result<Vec<ChunkHit>> {
        let searcher = self.reader.searcher();
        let mut query_parser =
            QueryParser::for_index(&self.index, vec![self.f_path, self.f_symbol, self.f_body]);
        query_parser.set_field_boost(self.f_path, 2.0);
        query_parser.set_field_boost(self.f_symbol, 3.0);
        query_parser.set_field_boost(self.f_body, 1.0);

        let expanded = crate::synonyms::expand_query_synonyms(query_str);
        let query = match query_parser.parse_query(&expanded) {
            Ok(q) => q,
            Err(_) => match query_parser.parse_query(query_str) {
                Ok(q) => q,
                Err(_) => {
                    // Escape query terms if grammar error
                    let escaped: String = query_str
                        .chars()
                        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == ' ')
                        .collect();
                    query_parser.parse_query(&escaped)?
                }
            },
        };

        let top_docs: Vec<(f32, DocAddress)> = searcher.search(
            query.as_ref(),
            &TopDocs::with_limit(limit * 2).order_by_score(),
        )?;
        let mut hits = Vec::new();

        for (rank, (score, doc_address)) in top_docs.into_iter().enumerate() {
            let retrieved: TantivyDocument = searcher.doc(doc_address)?;

            let path = retrieved
                .get_first(self.f_path)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let symbol = retrieved
                .get_first(self.f_symbol)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let kind = retrieved
                .get_first(self.f_kind)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let line_start = retrieved
                .get_first(self.f_line_start)
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u32;
            let line_end = retrieved
                .get_first(self.f_line_end)
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u32;
            let signature = retrieved
                .get_first(self.f_signature)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let chunk_text = retrieved
                .get_first(self.f_chunk)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            hits.push(ChunkHit {
                path,
                symbol,
                kind,
                line_start,
                line_end,
                signature,
                chunk_text,
                score: score as f64,
                rank,
            });
        }

        Ok(hits)
    }
}
