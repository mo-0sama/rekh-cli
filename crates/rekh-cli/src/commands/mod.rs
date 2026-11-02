//! CLI command dispatches for next-gen engine tools:
//! - Transaction atomic pipeline (`rekh tx`)
//! - Closed-loop auto-healer (`rekh heal`)
//! - Ephemeral runtime tracer (`rekh trace`)
//! - Call-graph regression bisector (`rekh bisect`)
//! - Synthetic test & mock generators (`rekh test-gen`, `scout mock-gen`)
//! - Boundary adversarial smoke fuzzer (`rekh fuzz-smoke`)
//! - AST codemods (`rekh morph`, `rekh mimic`)
//! - Quality audits (`rekh quality` - perf, semver, dead)
//! - Evolutionary hotspot radar & DB/env tools (`rekh hotspot`, `scout db-env`)
//! - Vision token optimization & regression diffing (`rekh vision`)

pub mod api;
pub mod audit_work;
pub mod brief;
pub mod changes;
pub mod clusters;
pub mod completions;
pub mod contracts;
pub mod daemon;
pub mod data;
pub mod dep_inspect;
pub mod diff;
pub mod eval;
pub mod expand;
pub mod gain;
pub mod graph;
pub mod history;
pub mod hook;
pub mod impact;
pub mod index;
pub mod localize;
pub mod man;
pub mod memory;
pub mod merge;
pub mod mutate;
pub mod outline;
pub mod pack;
pub mod patch;
pub mod projects;
pub mod read;
pub mod recall;
pub mod recipe;
pub mod regression;
pub mod remember;
pub mod run;
pub mod search;
pub mod slice;
pub mod standalone;
pub mod test;
pub mod web;

use anyhow::Result;
use clap::{Args, Subcommand};
use scout_core::heal::HealRequest;
use scout_core::tx::{MorphOp, ParamPosition, TxRequest};
use scout_store::Store;
use std::path::{Path, PathBuf};

// ==========================================
// 1. Transaction Command
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct TxArgs {
    /// Action: commit, dry-run, rollback.
    #[arg(default_value = "commit")]
    pub action: String,
    /// Enable automatic code formatting pass before commit.
    #[arg(long)]
    pub auto_format: bool,
    /// Enable auto-heal verification loop.
    #[arg(long)]
    pub auto_heal: bool,
    /// Run impacted unit tests in shadow workspace.
    #[arg(long)]
    pub test: bool,
    /// Ephemeral tracing when unit tests fail.
    #[arg(long)]
    pub auto_trace: bool,
    /// Token budget for transaction receipt.
    #[arg(long, default_value_t = 800)]
    pub budget: usize,
    /// Session identifier for rollback log.
    #[arg(long)]
    pub session: Option<String>,
}

pub fn run_tx(root: &Path, args: &TxArgs) -> Result<String> {
    let req = TxRequest {
        patches: Vec::new(),
        morph_ops: Vec::new(),
        auto_format: args.auto_format,
        auto_heal: args.auto_heal,
        run_impacted_tests: args.test,
        impact_config: scout_core::tx::ImpactTestConfig::default(),
        auto_trace_on_test_failure: args.auto_trace,
        budget: args.budget,
        session_id: args.session.clone(),
    };

    let store = Store::open(root).ok();
    let receipt = scout_shell::tx::execute_tx_in(root, store.as_ref(), req)?;
    let summary = format!(
        "### Transaction Receipt\n- Outcome: {:?}\n- Applied patches: {}\n- Healed diagnostics: {}\n- Rolled back: {}\n- Duration: {}ms\n\n{}",
        receipt.outcome,
        receipt.applied_patches,
        receipt.healed_diagnostics,
        receipt.rolled_back,
        receipt.elapsed_ms,
        receipt.brief.as_deref().unwrap_or("")
    );
    Ok(summary)
}

// ==========================================
// 2. Closed-Loop Auto-Heal Command
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct HealArgs {
    /// Target files or directories to heal.
    #[arg(trailing_var_arg = true)]
    pub targets: Vec<PathBuf>,
    /// Dry run mode: report candidate fixes without touching disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Max healing iterations.
    #[arg(long, default_value_t = 2)]
    pub max_iterations: usize,
    /// Optional compiler check command override.
    #[arg(long)]
    pub check_cmd: Option<String>,
    /// Session identifier for tracking fix runbooks.
    #[arg(long)]
    pub session: Option<String>,
    /// Token budget for report.
    #[arg(long, default_value_t = 800)]
    pub budget: usize,
}

pub fn run_heal(root: &Path, args: &HealArgs) -> Result<String> {
    let req = HealRequest {
        targets: args.targets.clone(),
        enabled_channels: vec![
            scout_core::heal::DiagnosticChannel::CompilerSuggestion,
            scout_core::heal::DiagnosticChannel::MissingImport,
            scout_core::heal::DiagnosticChannel::MemberTypo,
            scout_core::heal::DiagnosticChannel::Formatter,
        ],
        max_iterations: args.max_iterations,
        dry_run: args.dry_run,
        check_command: args.check_cmd.clone(),
        session_id: args.session.clone(),
    };

    let report = scout_shell::heal::execute_heal_in(root, req, None)?;
    let summary = format!(
        "### Auto-Heal Report\n- Initial errors: {}\n- Final errors: {}\n- Applied fixes: {}\n- Rolled back: {}\n- Elapsed: {}ms",
        report.initial_error_count,
        report.final_error_count,
        report.applied_fixes.len(),
        report.rolled_back,
        report.elapsed_ms
    );
    Ok(summary)
}

// ==========================================
// 3. Ephemeral Runtime Tracer
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct TraceArgs {
    /// Target function in format `path/to/file.rs::fn_name`.
    pub target: String,
    /// Test command executing the target code path.
    #[arg(long)]
    pub test: String,
    /// Maximum execution timeout in seconds.
    #[arg(long, default_value_t = 30)]
    pub timeout: u64,
}

pub fn run_trace(root: &Path, args: &TraceArgs) -> Result<String> {
    let opts = scout_shell::trace_runner::TraceOptions {
        cwd: root.to_path_buf(),
        timeout: std::time::Duration::from_secs(args.timeout),
        max_events: scout_shell::trace_runner::MAX_TRACE_EVENTS,
    };
    let timeline =
        scout_shell::trace_runner::TraceRunner::run_trace(&args.target, &args.test, &opts)?;
    Ok(timeline.to_markdown_table())
}

// ==========================================
// 4. Regression Bisector
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct BisectArgs {
    /// Failing test name or test specification.
    pub test: String,
    /// Known good git revision (default: HEAD~30).
    #[arg(long, default_value = "HEAD~30")]
    pub good: String,
    /// Known bad revision (default: HEAD).
    #[arg(long, default_value = "HEAD")]
    pub bad: String,
    /// Command to execute test.
    #[arg(long)]
    pub test_cmd: Option<String>,
}

pub fn run_bisect(root: &Path, args: &BisectArgs) -> Result<String> {
    let opts = scout_shell::bisect::BisectOptions {
        cwd: root.to_path_buf(),
        good_rev: args.good.clone(),
        bad_rev: Some(args.bad.clone()),
        test_cmd: args.test_cmd.clone(),
        ..Default::default()
    };
    let report = scout_shell::bisect::run_bisect(&args.test, &opts)?;
    Ok(report.to_markdown())
}

// ==========================================
// 5. Test & Mock Generators
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct TestGenArgs {
    /// Function target in format `path/to/file.rs::function_name`.
    pub target: String,
    /// Capture golden snapshot output.
    #[arg(long)]
    pub golden: bool,
    /// Write synthesized test directly to disk file.
    #[arg(long)]
    pub write: bool,
}

pub fn run_test_gen(args: &TestGenArgs) -> Result<String> {
    let res = scout_code::test_gen::generate_tests(&args.target, args.golden, args.write)?;
    let summary = format!(
        "### Generated Unit Tests for {}\n- Boundary Test Cases: {}\n- Written to disk: {}\n\n```rust\n{}\n```",
        res.function_name,
        res.boundary_values.len(),
        res.applied_to_disk,
        res.test_code
    );
    Ok(summary)
}

#[derive(Args, Debug, Clone)]
pub struct MockGenArgs {
    /// Trait or interface symbol to mock.
    pub symbol: String,
    /// Path to source file declaring the trait.
    #[arg(long)]
    pub source: Option<PathBuf>,
    /// Output file path to write generated fake struct.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

pub fn run_mock_gen(args: &MockGenArgs) -> Result<String> {
    let res = scout_code::mock_gen::generate_fake(
        &args.symbol,
        args.source.as_deref(),
        args.out.as_deref(),
    )?;
    let summary = format!(
        "### Generated Fake for `{}`\n- Methods mocked: {}\n- Output written: {}\n\n```rust\n{}\n```",
        res.fake_struct_name,
        res.methods_mocked.len(),
        res.out_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "stdout".to_string()),
        res.code
    );
    Ok(summary)
}

// ==========================================
// 6. Smoke Fuzzer
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct FuzzSmokeArgs {
    /// Function target in format `path/to/file.rs::function_name`.
    pub target: String,
}

pub fn run_fuzz_smoke(args: &FuzzSmokeArgs) -> Result<String> {
    let report = scout_shell::fuzz_smoke::execute_fuzz_smoke(&args.target)?;
    Ok(report.to_markdown())
}

// ==========================================
// 7. AST Codemods (Morph & Mimic)
// ==========================================

#[derive(Subcommand, Debug, Clone)]
pub enum MorphCmd {
    /// Add a parameter to a function signature and update all workspace call sites.
    AddParam {
        symbol: String,
        #[arg(long)]
        param_name: String,
        #[arg(long, default_value = "String")]
        param_type: String,
        #[arg(long, default_value = "Default::default()")]
        default_val: String,
    },
    /// Remove an unused parameter from a function signature and callers.
    RmParam {
        symbol: String,
        #[arg(long)]
        param_name: String,
    },
    /// Extract a block of lines into a new function.
    ExtractFn {
        file: PathBuf,
        #[arg(long)]
        start: usize,
        #[arg(long)]
        end: usize,
        #[arg(long)]
        name: String,
    },
}

pub fn run_morph(root: &Path, cmd: &MorphCmd) -> Result<String> {
    let op = match cmd {
        MorphCmd::AddParam {
            symbol,
            param_name,
            param_type,
            default_val,
        } => MorphOp::AddParam {
            symbol: symbol.clone(),
            decl: format!("{}: {}", param_name, param_type),
            call_arg: default_val.clone(),
            pos: ParamPosition::Last,
        },
        MorphCmd::RmParam { symbol, param_name } => MorphOp::RmParam {
            symbol: symbol.clone(),
            param_name: param_name.clone(),
        },
        MorphCmd::ExtractFn {
            file,
            start,
            end,
            name,
        } => MorphOp::ExtractFn {
            path: file.clone(),
            start_line: *start,
            end_line: *end,
            name: name.clone(),
        },
    };

    let store = Store::open(root)?;
    let res = scout_code::morph::run_morph(store.conn(), root, &op)?;
    Ok(format!(
        "### Morph Result: Success\n- Modified files: {}\n- Edits count: {}\n- Message: {}\n\nDiff:\n```\n{}\n```",
        res.modified_files.len(),
        res.edits_count,
        res.message,
        res.diff.as_deref().unwrap_or("No diff")
    ))
}

#[derive(Args, Debug, Clone)]
pub struct MimicArgs {
    /// Existing symbol pattern to clone.
    pub from: String,
    /// New symbol pattern to instantiate.
    pub to: String,
    /// Scope directory to replicate patterns within.
    #[arg(long, default_value = ".")]
    pub scope: PathBuf,
}

pub fn run_mimic(root: &Path, args: &MimicArgs) -> Result<String> {
    let scope_path = root.join(&args.scope);
    let res = scout_code::mimic::clone_pattern(&args.from, &args.to, &scope_path)?;
    Ok(format!(
        "### Mimic Pattern Cloning: {} -> {}\n- Files created: {}\n- Stubs to fill: {}\n- Summary: {}",
        args.from,
        args.to,
        res.created_files.len(),
        res.fill_stubs.len(),
        res.summary
    ))
}

// ==========================================
// 8. Quality Audits
// ==========================================

#[derive(Subcommand, Debug, Clone)]
pub enum QualityCmd {
    /// Detect nested loops and non-linear O(N^2) complexity hotspots.
    PerfCheck {
        #[arg(long)]
        changed: bool,
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
    /// Wire-level SemVer breaking change detection across exported interfaces.
    Semver {
        #[arg(long)]
        since: Option<String>,
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
    /// Scan or remove zero-reference dead code symbols.
    Dead {
        #[arg(long)]
        clean: bool,
        #[arg(long, default_value_t = 800)]
        budget: usize,
    },
}

pub fn run_quality(root: &Path, cmd: &QualityCmd) -> Result<String> {
    match cmd {
        QualityCmd::PerfCheck { changed, budget } => {
            let report = scout_code::perf_check::check_workspace(root, *changed)?;
            Ok(report.render(*budget))
        }
        QualityCmd::Semver { since, budget } => {
            let report = scout_code::semver::check_semver(root, since.as_deref())?;
            Ok(report.render(*budget))
        }
        QualityCmd::Dead { clean, budget } => {
            let report = if *clean {
                scout_code::dead::clean_dead_code(root)?
            } else {
                scout_code::dead::scan_dead_code(root)?
            };
            Ok(report.render(*budget))
        }
    }
}

// ==========================================
// 9. Hotspots & Cross-Boundary Audits
// ==========================================

#[derive(Args, Debug, Clone)]
pub struct HotspotArgs {
    #[arg(long, default_value_t = 10)]
    pub limit: usize,
    #[arg(long, default_value_t = 600)]
    pub budget: usize,
}

pub fn run_hotspot(root: &Path, args: &HotspotArgs) -> Result<String> {
    let hotspots = scout_data::hotspot::compute_hotspots(root, args.limit)?;
    let report = scout_data::hotspot::HotspotReport {
        top_hotspots: hotspots,
        coupling_alerts: scout_data::hotspot::working_tree_coupling_alerts(root)
            .unwrap_or_default(),
    };
    Ok(report.render(args.budget))
}

#[derive(Subcommand, Debug, Clone)]
pub enum DbEnvCmd {
    /// Introspect database schema tables.
    DbSchema {
        #[arg(long, default_value_t = 600)]
        budget: usize,
    },
    /// Audit database queries for patterns and indexes.
    DbAudit {
        #[arg(long, default_value_t = 600)]
        budget: usize,
    },
    /// Audit environment variable discrepancies between code, .env, and docker-compose.
    Env {
        #[arg(long, default_value_t = 600)]
        budget: usize,
    },
    /// Detect polyglot contract drift between backend routes and frontend clients.
    Bridge {
        #[arg(long, default_value_t = 600)]
        budget: usize,
    },
}

pub fn run_db_env(root: &Path, cmd: &DbEnvCmd) -> Result<String> {
    match cmd {
        DbEnvCmd::DbSchema { budget } => {
            let tables = scout_data::db::introspect_schema(root)?;
            Ok(scout_data::db::render_schema(&tables, *budget))
        }
        DbEnvCmd::DbAudit { budget } => {
            let audit = scout_data::db::audit_database(root)?;
            Ok(audit.render(*budget))
        }
        DbEnvCmd::Env { budget } => {
            let report = scout_data::env::check_env_drift(root)?;
            Ok(report.render(*budget))
        }
        DbEnvCmd::Bridge { budget } => {
            let mut store = Store::open(root)?;
            let report = scout_code::bridge::scan_workspace_bridges(root, &mut store)?;
            let text = format!(
                "### Polyglot Bridge Analysis\n- Matched pairs: {}\n- Unmatched backend routes: {}\n- Unmatched frontend calls: {}\n- DTO warnings: {}",
                report.matched_bridges.len(),
                report.unmatched_backend_routes.len(),
                report.unmatched_frontend_calls.len(),
                report.dto_drift_warnings.len()
            );
            Ok(scout_pack::compress::compress(&text, *budget).text)
        }
    }
}

// ==========================================
// 10. Vision Command
// ==========================================

#[derive(Subcommand, Debug, Clone)]
pub enum VisionCmd {
    /// Compute 64-bit dHash perceptual fingerprint.
    Dhash { image: PathBuf },
    /// Snap image to AI model vision grid and estimate token savings.
    Snap {
        image: PathBuf,
        #[arg(long, default_value = "openai")]
        provider: String,
    },
    /// Visual regression diff between reference and target images.
    Diff {
        expected: PathBuf,
        actual: PathBuf,
        #[arg(long)]
        no_crop: bool,
        /// Write the diff visualisation to this PNG path.
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    /// Extract representative keyframes from an image or animation (GIF / animated WebP).
    Keyframes {
        image: PathBuf,
        #[arg(long, default_value_t = 6)]
        max_frames: usize,
    },
}

/// Animation tooling (`rekh gif ...`).
#[derive(Subcommand, Debug, Clone)]
pub enum GifCmd {
    /// Extract representative keyframes from a GIF / animated WebP.
    Keyframes {
        image: PathBuf,
        #[arg(long, default_value_t = 6)]
        max_frames: usize,
    },
    /// Stitch keyframes into a labelled contact-sheet PNG.
    Filmstrip {
        image: PathBuf,
        #[arg(long, default_value_t = 6)]
        max_frames: usize,
        /// Output PNG path (default: <image>.filmstrip.png).
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
}

pub fn run_gif(root: &Path, cmd: &GifCmd) -> Result<String> {
    match cmd {
        GifCmd::Keyframes { image, max_frames } => run_vision(
            root,
            &VisionCmd::Keyframes {
                image: image.clone(),
                max_frames: *max_frames,
            },
        ),
        GifCmd::Filmstrip {
            image,
            max_frames,
            output,
        } => {
            let p = root.join(image);
            let frames = scout_vision::decode_frames(&p)?;
            let kfs = scout_vision::extract_keyframes(&frames, *max_frames);
            let sheet = scout_vision::create_filmstrip(&kfs);
            let out = output.clone().unwrap_or_else(|| {
                let mut s = image.clone().into_os_string();
                s.push(".filmstrip.png");
                PathBuf::from(s)
            });
            sheet.save(root.join(&out))?;
            Ok(format!(
                "### Filmstrip\n- Source: {} ({} frames decoded)\n- Keyframes: {}\n- Written: {}",
                image.display(),
                frames.len(),
                kfs.len(),
                out.display()
            ))
        }
    }
}

pub fn run_vision(root: &Path, cmd: &VisionCmd) -> Result<String> {
    match cmd {
        VisionCmd::Dhash { image } => {
            let p = root.join(image);
            let img = image::open(&p)?;
            let hash = scout_vision::compute_dhash(&img);
            Ok(format!(
                "### 64-bit dHash\n- Image: {}\n- Hash: `0x{:016x}`",
                image.display(),
                hash
            ))
        }
        VisionCmd::Snap { image, provider } => {
            let p = root.join(image);
            let img = image::open(&p)?;
            let prov = match provider.as_str() {
                "anthropic" => scout_vision::VisionProvider::Anthropic,
                "gemini" => scout_vision::VisionProvider::Gemini,
                _ => scout_vision::VisionProvider::OpenAi,
            };
            let (_fitted, report) = scout_vision::snap_to_provider_grid(&img, prov, 2);
            Ok(format!(
                "### Vision Tile Snapping ({})\n- Original: {}x{}\n- Fitted: {}x{}\n- Tokens Before: {}\n- Tokens After: {}\n- Savings: {:.1}%",
                provider,
                report.original_dims.0, report.original_dims.1,
                report.fitted_dims.0, report.fitted_dims.1,
                report.estimated_tokens_before, report.estimated_tokens_after,
                if report.estimated_tokens_before > 0 {
                    100.0 * (1.0 - (report.estimated_tokens_after as f64 / report.estimated_tokens_before as f64))
                } else {
                    0.0
                }
            ))
        }
        VisionCmd::Diff {
            expected,
            actual,
            no_crop,
            output,
        } => {
            let p1 = root.join(expected);
            let p2 = root.join(actual);
            let img1 = image::open(&p1)?;
            let img2 = image::open(&p2)?;
            let (diff_img, stats) = scout_vision::visual_diff(&img1, &img2, !no_crop);
            let written = match output {
                Some(out) => {
                    diff_img.save(root.join(out))?;
                    format!("\n- Diff image: {}", out.display())
                }
                None => String::new(),
            };
            Ok(format!(
                "### Visual Regression Diff\n- Image A: {}\n- Image B: {}\n- Mismatched pixels: {}\n- Mismatch %: {:.2}%\n- Bounding box: {:?}{}",
                expected.display(), actual.display(), stats.mismatched_pixels, stats.mismatch_percentage, stats.bounding_box, written
            ))
        }
        VisionCmd::Keyframes { image, max_frames } => {
            let p = root.join(image);
            let frames = scout_vision::decode_frames(&p)?;
            let kfs = scout_vision::extract_keyframes(&frames, *max_frames);
            Ok(format!(
                "### Keyframes Extraction\n- Source: {}\n- Frames decoded: {}\n- Extracted keyframes: {}",
                image.display(),
                frames.len(),
                kfs.len()
            ))
        }
    }
}
