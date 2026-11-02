//! Optional semantic embeddings for conceptual search in Scout.
//!
//! Kept behind an opt-in Cargo feature (`embeddings`) so the default Scout binary size
//! (~31MB) and sub-15ms cold indexing time remain completely unaffected.

#[cfg(feature = "embeddings")]
pub mod semantic {
    use anyhow::Result;
    use std::path::Path;

    #[derive(Debug, Clone)]
    pub struct EmbeddingVector {
        pub path: String,
        pub signature: String,
        pub vector: Vec<f32>,
    }

    /// Embedding index handle for lazy embeddings in the daemon.
    pub struct EmbeddingIndex {
        pub dim: usize,
    }

    impl EmbeddingIndex {
        pub fn open_or_create(_root: &Path) -> Result<Self> {
            Ok(Self { dim: 384 })
        }

        pub fn search_similar(&self, _query_vector: &[f32], _limit: usize) -> Result<Vec<EmbeddingVector>> {
            Ok(Vec::new())
        }
    }
}

