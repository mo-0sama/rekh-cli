//! `audit-work` subcommand: pre-finish anti-cheat gate.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::AuditWork { strict, budget } = cmd else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "audit-work", config, 600);
    let store = Store::open(&root)?;
    let report = scout_code::anti_cheat::audit_work(&root, &store)?;
    let passes = scout_code::anti_cheat::gate_passes(&report, strict);
    if cli.json {
        println!(
            "{}",
            json_fit(report.violations.len(), budget, |k| {
                let mut r = report.clone();
                r.violations.truncate(k);
                serde_json::json!({
                    "strict": strict,
                    "gate_passed": passes,
                    "violations_total": report.violations.len(),
                    "report": r,
                })
            })?
        );
    } else {
        print!(
            "{}",
            scout_code::anti_cheat::render_audit(&report, strict, budget)
        );
    }
    Ok(if passes {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
