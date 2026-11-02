//! `recipe` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Recipe { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        RecipeAction::List => {
            let recipes = scout_recipes::load_all_recipes(&root);
            if cli.json {
                println!("{}", json_out(&recipes)?);
            } else {
                println!("Available Scout recipes ({}):", recipes.len());
                for r in recipes {
                    println!("  {:16} {}", r.name, r.description);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        RecipeAction::Run {
            name,
            task,
            budget,
            session,
        } => {
            let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
            let task_str = if task.trim().is_empty() {
                format!("recipe: {}", name)
            } else {
                task
            };
            let mut brief =
                scout_recipes::run_recipe_or_route(&root, &task_str, Some(&name), budget, false)?;

            if let Some(ref sid) = session_id {
                if let Ok(store) = Store::open(&root) {
                    if let Ok(Some(prev_json)) = store.get_session_brief(sid) {
                        if let Ok(prev_snap) = serde_json::from_str::<BriefSnapshot>(&prev_json) {
                            apply_delta(&mut brief, &prev_snap);
                        }
                    }
                    let snap = BriefSnapshot::from_brief(&brief);
                    if let Ok(snap_json) = serde_json::to_string(&snap) {
                        let _ = store.set_session_brief(sid, &snap_json);
                    }
                }
            }

            if cli.json {
                brief.markdown = Some(render_brief(&brief, cli.format));
                print_brief_json(&brief, &cli.json_fields)?;
            } else {
                print!("{}", render_brief(&brief, cli.format));
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
