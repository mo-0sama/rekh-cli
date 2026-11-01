//! Token reduction primitives. Nothing here calls a model: every step is a
//! deterministic algorithm chosen to drop redundancy while keeping signal.
//!
//! - [`tokens`]: exact o200k token counts so budgets are real, not guesses.
//! - [`drain`]: Drain online log-template mining; thousands of similar lines become a few templates.
//! - [`simhash`]: 64-bit SimHash for near-duplicate detection.
//! - [`budget`]: greedy value-density knapsack under a hard token budget.
//! - [`celf`]: submodular CELF knapsack packer maximizing information coverage.
//! - [`redactor`]: high-performance Aho-Corasick multi-pattern secret scanner.
//! - [`compress`]: the pipeline that combines them for arbitrary tool output.

pub mod ansi;
pub mod budget;
pub mod celf;
pub mod compress;
pub mod drain;
pub mod redact;
pub mod redactor;
pub mod simhash;
pub mod tokens;

pub use celf::{pack_submodular_celf, pack_submodular_celf_default, PackCandidate};
pub use redactor::{redact_secrets, AhoRedactor, RedactorConfig};
