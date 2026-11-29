use anyhow::{anyhow, bail, Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use rekh_brief::{
    apply_delta, assemble, render_compact, render_markdown, run_section, workspace_section,
    BriefSnapshot,
};
use rekh_daemon::EngineService;
use rekh_shell::{execute, ExecOptions, RunReport};
use rekh_store::Store;
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod hook;
use hook::HookAction;

pub mod commands;
use commands::standalone::{
    execute_archive_list, execute_archive_read, execute_audit_licenses, execute_http,
    execute_regex_test, ArchiveCmd, AuditLicensesArgs, HttpArgs, RegexCmd,
};
use commands::{
    run_bisect, run_db_env, run_fuzz_smoke, run_gif, run_heal, run_hotspot, run_mimic,
    run_mock_gen, run_morph, run_quality, run_test_gen, run_trace, run_tx, run_vision, BisectArgs,
    DbEnvCmd, FuzzSmokeArgs, GifCmd, HealArgs, HotspotArgs, MimicArgs, MockGenArgs, MorphCmd,
    QualityCmd, TestGenArgs, TraceArgs, TxArgs, VisionCmd,
};

mod cli;
mod doctor;
mod repl;
mod util;
pub(crate) use cli::*;
pub(crate) use doctor::*;
pub(crate) use repl::*;
pub(crate) use util::*;

/// Resolved invocation context handed to every subcommand.
pub(crate) struct Ctx {
    pub(crate) root: PathBuf,
    pub(crate) cwd: PathBuf,
    pub(crate) config: rekh_core::RekhConfig,
    pub(crate) global: Global,
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("rekh: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn real_main() -> Result<ExitCode> {
    let Cli { global, cmd } = Cli::parse();
    PRETTY_JSON.store(global.pretty, std::sync::atomic::Ordering::Relaxed);
    crate::util::set_json_fields(&global.json_fields);
    if global.cache_stable {
        std::env::set_var("REKH_CACHE_STABLE", "1");
    }
    if let Some(ref s) = global.store {
        std::env::set_var("REKH_STORE", s);
    }
    let cwd = std::env::current_dir()?;
    let root = global
        .root
        .clone()
        .unwrap_or_else(|| rekh_core::find_root(&cwd));
    let config = rekh_core::RekhConfig::load(&root);
    let ctx = Ctx {
        root: root.clone(),
        cwd: cwd.clone(),
        config,
        global,
    };
    let cli = &ctx.global;
    let config = &ctx.config;

    match cmd {
        cmd @ Cmd::Run { .. } => commands::run::run(&ctx, cmd),
        cmd @ Cmd::Test { .. } => commands::test::run(&ctx, cmd),
        cmd @ Cmd::Brief { .. } => commands::brief::run(&ctx, cmd),
        cmd @ Cmd::Pack { .. } => commands::pack::run(&ctx, cmd),
        Cmd::Tokens { file } => {
            let n = rekh_pack::tokens::count(&read_input(file)?);
            if cli.json {
                println!("{}", serde_json::json!({ "tokens": n }));
            } else {
                println!("{n}");
            }
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Expand { .. } => commands::expand::run(&ctx, cmd),
        cmd @ Cmd::Index => commands::index::run(&ctx, cmd),
        cmd @ Cmd::Search { .. } => commands::search::run(&ctx, cmd),
        cmd @ Cmd::Map { clusters: true, .. } => commands::clusters::run(&ctx, cmd),
        Cmd::Map {
            budget,
            focus,
            contracts,
            scope,
            ..
        } => {
            let budget = rekh_core::resolve_budget(budget, "map", config, 2000);
            let service = rekh_daemon::get_service(&root);
            let map = service.map_scoped(budget, focus.as_deref(), contracts, scope.as_deref())?;
            if cli.json {
                println!("{}", json_out(&map)?);
            } else {
                print!("{}", map.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Projects => commands::projects::run(&ctx, cmd),
        Cmd::Mcp { profile, tools } => {
            let prof_str = profile
                .or_else(|| rekh_core::paths::env_var("REKH_MCP_PROFILE").ok())
                .unwrap_or_else(|| "full".to_string());
            let prof = rekh_mcp::profiles::parse(&prof_str)?;
            let server = rekh_mcp::McpServer::with_profile(root, prof, tools)?;
            server.run_stdio()?;
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Daemon { .. } => commands::daemon::run(&ctx, cmd),
        cmd @ Cmd::Remember { .. } => commands::remember::run(&ctx, cmd),
        cmd @ Cmd::Recall { .. } => commands::recall::run(&ctx, cmd),
        cmd @ Cmd::Memory { .. } => commands::memory::run(&ctx, cmd),
        cmd @ Cmd::Web { .. } => commands::web::run(&ctx, cmd),
        cmd @ Cmd::Recipe { .. } => commands::recipe::run(&ctx, cmd),
        Cmd::Repl { budget, session } => {
            let budget = rekh_core::resolve_budget(budget, "repl", config, 4000);
            run_repl(&root, budget, session, cli.format)?;
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Eval { .. } => commands::eval::run(&ctx, cmd),
        cmd @ Cmd::Slice { .. } => commands::slice::run(&ctx, cmd),
        cmd @ Cmd::Impact { .. } => commands::impact::run(&ctx, cmd),
        cmd @ Cmd::Graph { .. } => commands::graph::run(&ctx, cmd),
        cmd @ Cmd::Patch { .. } => commands::patch::run(&ctx, cmd),
        cmd @ Cmd::Contracts { .. } => commands::contracts::run(&ctx, cmd),
        cmd @ Cmd::Regression { .. } => commands::regression::run(&ctx, cmd),
        cmd @ Cmd::Merge { .. } => commands::merge::run(&ctx, cmd),
        cmd @ Cmd::Completions { .. } => commands::completions::run(&ctx, cmd),
        cmd @ Cmd::Man => commands::man::run(&ctx, cmd),
        Cmd::Doctor => run_doctor(&root, cli.json),
        cmd @ Cmd::Hook { .. } => commands::hook::run(&ctx, cmd),
        cmd @ Cmd::History { .. } => commands::history::run(&ctx, cmd),
        cmd @ Cmd::Edit { .. } => commands::edit::run(&ctx, cmd),
        cmd @ Cmd::Handoff { .. } => commands::handoff::run(&ctx, cmd),
        cmd @ Cmd::Outline { .. } => commands::outline::run(&ctx, cmd),
        cmd @ Cmd::Data { .. } => commands::data::run(&ctx, cmd),
        cmd @ Cmd::Read { .. } => commands::read::run(&ctx, cmd),
        Cmd::Ask { question, budget } => {
            let budget = rekh_core::resolve_budget(budget, "ask", config, 1200);
            let store = Store::open(&root).ok();
            let res = rekh_read::ask::ask(&root, store.as_ref(), &question.join(" "), budget)?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!("{}", res.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Changes { .. } => commands::changes::run(&ctx, cmd),
        cmd @ Cmd::Diff { .. } => commands::diff::run(&ctx, cmd),
        cmd @ Cmd::Gain { .. } => commands::gain::run(&ctx, cmd),
        cmd @ Cmd::Api { .. } => commands::api::run(&ctx, cmd),
        Cmd::Dupes { budget } => {
            let budget = rekh_core::resolve_budget(budget, "dupes", config, 1500);
            let rep = rekh_code::find_duplicates(&root)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("{}", rep.render(budget));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Unused { budget } => {
            let budget = rekh_core::resolve_budget(budget, "unused", config, 1500);
            let store = Store::open(&root)?;
            let rep = rekh_code::find_unused_symbols(&root, &store)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("{}", rep.render(budget));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Tx(args) => {
            let text = run_tx(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Heal(args) => {
            let report = run_heal(&root, &args)?;
            if cli.json {
                let cli_rep = rekh_core::heal::HealCliReport::from(&report);
                println!("{}", json_out(&cli_rep)?);
            } else {
                println!("{}", report.summary());
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Trace(args) => {
            let text = run_trace(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Bisect(args) => {
            let text = run_bisect(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::TestGen(args) => {
            let text = run_test_gen(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::FuzzSmoke(args) => {
            let text = run_fuzz_smoke(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Morph(cmd) => {
            let text = run_morph(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Mimic(args) => {
            let text = run_mimic(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::MockGen(args) => {
            let text = run_mock_gen(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Quality(cmd) => {
            let text = run_quality(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Hotspot(args) => {
            if cli.json {
                let report =
                    rekh_data::hotspot::build_hotspot_report(&root, args.limit, args.since)?;
                println!("{}", json_out(&report)?);
            } else {
                let text = run_hotspot(&root, &args)?;
                println!("{}", text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::DbEnv(cmd) => {
            let text = run_db_env(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Vision(cmd) => {
            let text = run_vision(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Gif(cmd) => {
            let text = run_gif(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Http(args) => {
            let text = execute_http(&args, &root)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Regex(RegexCmd::Test(args)) => {
            let text = execute_regex_test(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Archive(ArchiveCmd::List { path, budget }) => {
            let text = execute_archive_list(&path, budget)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Archive(ArchiveCmd::Read {
            path,
            inner_file,
            budget,
        }) => {
            let text = execute_archive_read(&path, &inner_file, budget)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        cmd @ Cmd::Mutate { .. } => commands::mutate::run(&ctx, cmd),
        cmd @ Cmd::Localize { .. } => commands::localize::run(&ctx, cmd),
        cmd @ Cmd::AuditWork { .. } => commands::audit_work::run(&ctx, cmd),
        cmd @ Cmd::DepInspect { .. } => commands::dep_inspect::run(&ctx, cmd),
        Cmd::AuditLicenses(args) => {
            let text = execute_audit_licenses(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
    }
}
