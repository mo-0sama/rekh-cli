//! `run` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cwd = ctx.cwd.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Run {
        command,
        exec,
        budget,
        impact,
        session,
        full,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "run", config, 800);
    let store = Store::open(&root)?;
    let cmd_str = command.join(" ");
    let mut effective_cmd = cmd_str.clone();

    if impact {
        if let Ok(output) = std::process::Command::new("git")
            .args(["diff", "--name-only", "HEAD"])
            .current_dir(&root)
            .output()
        {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let changed_files: Vec<&str> = stdout
                    .lines()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect();
                let mut affected_tests = std::collections::HashSet::new();
                for cf in changed_files {
                    if let Ok(rep) = scout_code::analyze_impact(store.conn(), cf, 2, 0.1) {
                        for t in rep.affected_tests {
                            affected_tests.insert(t);
                        }
                    }
                }
                if !affected_tests.is_empty() {
                    let mut tests_vec: Vec<String> = affected_tests.into_iter().collect();
                    tests_vec.sort();
                    eprintln!(
                        "rekh impact: targeting {} affected test fixture(s): {}",
                        tests_vec.len(),
                        tests_vec.join(", ")
                    );
                    effective_cmd = scout_code::build_impact_test_command(&cmd_str, &tests_vec);
                } else {
                    eprintln!("rekh impact: no affected tests mapped from git diff; falling back to full suite");
                }
            }
        }
    }

    let started = Instant::now();
    let mut report = execute(Some(&store), &effective_cmd, &exec.options(cwd, budget / 2))?;
    scout_shell::workflows::record_green_if_test_run(&store, &root, &effective_cmd, &report);

    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    if let Some(ref sid) = session_id {
        let _ = scout_shell::compute_and_record_run_delta(&store, sid, &cmd_str, &mut report);
        if !full
            && (report.excerpt.is_some()
                || (report.diagnostics.is_empty() && report.failing_tests.is_empty()))
        {
            let raw_text = report
                .raw_handle
                .as_deref()
                .and_then(|h| store.get(h.trim_start_matches("h:")).ok().flatten())
                .map(|(_, b)| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_else(|| {
                    format!(
                        "{}\n{}",
                        report.summary.as_deref().unwrap_or(""),
                        report.excerpt.as_deref().unwrap_or("")
                    )
                });
            let turn = store.get_session_turn(sid).unwrap_or(1);
            if let Ok(dd) =
                scout_shell::compute_and_record_drain_delta(&store, sid, &cmd_str, &raw_text, turn)
            {
                report.drain_delta = dd;
            }
        }
        let exit_code = report.exit_code.unwrap_or(0);
        let mut text_lines = Vec::new();
        for d in &report.diagnostics {
            text_lines.push(format!(
                "error[{}] {}",
                d.code.as_deref().unwrap_or(""),
                d.message
            ));
        }
        for t in &report.failing_tests {
            text_lines.push(format!("test {} failed", t.name));
        }
        let sigs = scout_memory::extract_diagnostic_signatures(&text_lines);
        let _ = scout_memory::auto_harvest_runbook(store.conn(), &root, sid, exit_code, &sigs);
    }

    let brief = assemble(
        &report.command,
        vec![run_section(&report)],
        report.raw_tokens,
        budget,
        ms(started),
    );
    let rendered = render_brief(&brief, cli.format);
    let out_tokens = scout_pack::tokens::count(&rendered);
    let _ = store.record_telemetry(session_id.as_deref(), "run", report.raw_tokens, out_tokens);

    if cli.json {
        println!("{}", json_out(&report)?);
    } else {
        print!("{rendered}");
    }
    Ok(exit_code_of(&report))
}
