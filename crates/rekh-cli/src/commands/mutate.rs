//! `mutate` subcommand: differential AST mutation verification.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Mutate {
        diff,
        max_mutants,
        test_cmd,
        budget,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    if !diff {
        bail!("`rekh mutate` currently supports only --diff (mutate the uncommitted diff)");
    }
    let budget = scout_core::resolve_budget(budget, "mutate", config, 600);
    scout_daemon::get_service(&root).refresh()?;
    let store = Store::open(&root)?;
    let base = test_cmd.unwrap_or_else(|| scout_recipes::default_test_command(&root));
    let out = scout_shell::workflows::run_mutate_diff(&store, &root, &base, max_mutants, budget)?;
    if cli.json {
        let n = out.report.survived_mutants.len();
        println!(
            "{}",
            json_fit(n, budget, |k| {
                let mut report = out.report.clone();
                report.survived_mutants.truncate(k);
                serde_json::json!({
                    "run_id": out.run_id,
                    "git_diff_hash": out.git_diff_hash,
                    "uncompilable": out.uncompilable,
                    "survivors_shown": k,
                    "report": report,
                })
            })?
        );
    } else {
        let header = format!(
            "## Mutation score {:.0}% ({} killed, {} survived, {} timed out, {} uncompilable; {} evaluated, run {})",
            out.report.mutation_score_pct,
            out.report.killed,
            out.report.survived,
            out.report.timed_out,
            out.uncompilable,
            out.report.total_evaluated,
            out.run_id
        );
        let mut lines = vec![header];
        lines.extend(out.markdown.lines().map(str::to_string));
        print!("{}", scout_pack::budget::fit_lines(&lines, budget));
    }
    Ok(ExitCode::SUCCESS)
}
