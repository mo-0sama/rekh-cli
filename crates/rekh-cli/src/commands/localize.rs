//! `localize` subcommand: Ochiai spectrum + backward-slice fault localization.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Localize {
        test,
        also_tests,
        targets,
        test_cmd,
        budget,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "localize", config, 800);
    let explicit = targets
        .iter()
        .map(|t| {
            t.split_once("::")
                .map(|(f, n)| (PathBuf::from(f), n.trim().to_string()))
                .ok_or_else(|| anyhow!("--target must be `path/to/file.ext::function`, got `{t}`"))
        })
        .collect::<Result<Vec<_>>>()?;
    scout_daemon::get_service(&root).refresh()?;
    let store = Store::open(&root)?;
    let base = test_cmd.unwrap_or_else(|| scout_recipes::default_test_command(&root));
    let out = scout_shell::workflows::run_localize_test(
        &store,
        &root,
        &base,
        &test,
        &also_tests,
        explicit,
        budget,
    )?;
    if cli.json {
        println!(
            "{}",
            json_fit(out.suspects.len(), budget, |k| serde_json::json!({
                "failing": out.failing,
                "passing": out.passing,
                "timed_out": out.timed_out,
                "elapsed_ms": out.elapsed_ms,
                "suspects": &out.suspects[..k],
            }))?
        );
    } else if out.markdown.is_empty() {
        println!("No suspects found for `{test}`.");
    } else {
        print!("{}", out.markdown);
    }
    Ok(ExitCode::SUCCESS)
}
