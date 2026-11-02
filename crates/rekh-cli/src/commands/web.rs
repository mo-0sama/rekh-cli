//! `web` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Web { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        WebAction::Fetch { url, query, budget } => {
            let store = Store::open(&root).ok();
            let res = scout_web::fetch_and_extract(&url, query.as_deref(), budget, store.as_ref())?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!("{}", res.markdown);
            }
            Ok(ExitCode::SUCCESS)
        }
        WebAction::Search {
            query,
            fetch,
            budget,
        } => {
            let store = Store::open(&root).ok();
            let res = scout_web::web_search(&query, fetch, budget, store.as_ref())?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!(
                    "Search: \"{}\" ({} hits, {} pages fetched)\n",
                    res.query,
                    res.hits.len(),
                    res.pages.len()
                );
                for hit in &res.hits {
                    println!("- [{}]({}): {}\n", hit.title, hit.url, hit.snippet);
                }
                for page in &res.pages {
                    println!(
                        "\n---\n### [{}]({})\n\n{}\n",
                        page.title, page.url, page.markdown
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
