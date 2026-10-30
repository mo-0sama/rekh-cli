//! Token reduction primitives. Nothing here calls a model: every step is a
//! deterministic algorithm chosen to drop redundancy while keeping signal.
//!
//! - [`tokens`]: exact o200k token counts so budgets are real, not guesses.
//! - [`drain`]: Drain online log-template mining; thousands of similar lines become a few templates.
//! - [`simhash`]: 64-bit SimHash for near-duplicate detection.
//! - [`budget`]: greedy value-density knapsack under a hard token budget.
//! - [`compress`]: the pipeline that combines them for arbitrary tool output.

pub mod ansi;
pub mod budget;
pub mod compress;
pub mod drain;
pub mod redact;
pub mod simhash;
pub mod tokens;

pub use redact::redact_secrets;
