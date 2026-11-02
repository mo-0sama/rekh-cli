//! Interactive REPL.

use crate::*;

pub(crate) fn run_repl(
    root: &Path,
    default_budget: usize,
    session: Option<String>,
    format: OutputFormat,
) -> Result<()> {
    let mut rl = DefaultEditor::new()?;
    let session_id = session
        .or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok())
        .unwrap_or_else(|| format!("repl-{}", std::process::id()));
    let mut budget = default_budget;
    let mut json_mode = false;

    eprintln!("Scout REPL (session: {})", session_id);
    eprintln!("Type subcommands ('search <q>', 'map'), free-text tasks, or ':quit'");
    eprintln!("Commands: :budget <N>, :json, :expand <target>, :help, :quit\n");

    loop {
        let readline = rl.readline("rekh> ");
        match readline {
            Ok(line) => {
                let line_str = line.trim();
                if line_str.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(line_str);

                if line_str == ":quit"
                    || line_str == ":exit"
                    || line_str == "quit"
                    || line_str == "exit"
                {
                    break;
                }
                if line_str == ":help" {
                    println!("Special commands:");
                    println!(
                        "  :budget <N>   - Set default token budget (current: {})",
                        budget
                    );
                    println!(
                        "  :json         - Toggle JSON output (current: {})",
                        json_mode
                    );
                    println!("  :expand <tgt> - Expand handle or file/symbol");
                    println!("  :quit         - Exit REPL");
                    println!(
                        "Any other input is executed as a subcommand or routed as a task brief."
                    );
                    continue;
                }
                if line_str == ":json" {
                    json_mode = !json_mode;
                    println!("JSON output: {}", json_mode);
                    continue;
                }
                if let Some(rest) = line_str.strip_prefix(":budget ") {
                    if let Ok(b) = rest.trim().parse::<usize>() {
                        budget = b;
                        println!("Budget set to {}", budget);
                    } else {
                        println!("Invalid budget number");
                    }
                    continue;
                }
                if let Some(rest) = line_str.strip_prefix(":expand ") {
                    let store = Store::open(root).ok();
                    if let Some(ref s) = store {
                        match scout_code::expand_target(root, s, rest.trim(), None, None) {
                            Ok(exp) => println!("{}", exp.text),
                            Err(e) => println!("Error expanding: {}", e),
                        }
                    }
                    continue;
                }

                let brief_result = if let Some(q) = line_str.strip_prefix("search ") {
                    scout_recipes::run_recipe_or_route(
                        root,
                        &format!("search for {}", q.trim()),
                        Some("find"),
                        budget,
                        false,
                    )
                } else if line_str == "map" || line_str.starts_with("map ") {
                    scout_recipes::run_recipe_or_route(
                        root,
                        "code map and architecture",
                        Some("explore"),
                        budget,
                        false,
                    )
                } else {
                    scout_recipes::run_recipe_or_route(root, line_str, None, budget, false)
                };

                match brief_result {
                    Ok(mut brief) => {
                        if let Ok(store) = Store::open(root) {
                            if let Ok(Some(prev_json)) = store.get_session_brief(&session_id) {
                                if let Ok(prev_snap) =
                                    serde_json::from_str::<BriefSnapshot>(&prev_json)
                                {
                                    apply_delta(&mut brief, &prev_snap);
                                }
                            }
                            let snap = BriefSnapshot::from_brief(&brief);
                            if let Ok(snap_json) = serde_json::to_string(&snap) {
                                let _ = store.set_session_brief(&session_id, &snap_json);
                            }
                        }

                        if json_mode {
                            println!("{}", json_out(&brief).unwrap_or_default());
                        } else {
                            print!("{}", render_brief(&brief, format));
                        }
                    }
                    Err(e) => {
                        println!("Error: {}", e);
                    }
                }
            }
            Err(ReadlineError::Interrupted) | Err(ReadlineError::Eof) => {
                break;
            }
            Err(err) => {
                println!("Error: {:?}", err);
                break;
            }
        }
    }
    Ok(())
}
