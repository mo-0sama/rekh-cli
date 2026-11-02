//! `search` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Search {
        query,
        limit,
        budget,
        regex,
        scope,
        semantic: _,
        changed,
        since,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "search", config, 1500);
    let file_filter = if changed || since.is_some() {
        Some(scout_search::git_changed_files(
            &root,
            changed,
            since.as_deref(),
        )?)
    } else {
        None
    };
    let service = scout_daemon::get_service(&root);
    let res = service.search_filtered(
        &query,
        limit,
        budget,
        regex,
        scope.as_deref(),
        file_filter.as_ref(),
    )?;
    if cli.json {
        println!("{}", json_out(&res)?);
    } else {
        let has_evidence = !res.items.is_empty();
        let section = scout_core::Section {
            title: format!(
                "Search: \"{}\" ({} results, {}ms)",
                res.query,
                res.items.len(),
                res.elapsed_ms
            ),
            stable: false,
            items: res.items,
            handle: None,
            elided: 0,
        };
        let brief = scout_core::Brief {
            task: format!("search \"{query}\""),
            sections: vec![section],
            stats: scout_core::Stats {
                raw_tokens: 0,
                packed_tokens: res.packed_tokens,
                budget,
                elapsed_ms: res.elapsed_ms,
            },
            evidence: has_evidence,
            markdown: None,
        };
        print!("{}", render_brief(&brief, cli.format));
    }
    Ok(ExitCode::SUCCESS)
}
