//! `merge` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Merge {
        file,
        base,
        ours,
        theirs,
        output,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let report = if let (Some(o), Some(t)) = (&ours, &theirs) {
        let full_o = if o.is_absolute() {
            o.clone()
        } else {
            root.join(o)
        };
        let full_t = if t.is_absolute() {
            t.clone()
        } else {
            root.join(t)
        };
        let full_out = output.as_ref().map(|p| {
            if p.is_absolute() {
                p.clone()
            } else {
                root.join(p)
            }
        });

        if full_o.exists() && full_t.exists() {
            let full_b = if let Some(b) = &base {
                if b.is_absolute() {
                    b.clone()
                } else {
                    root.join(b)
                }
            } else {
                full_o.clone()
            };
            scout_code::merge_3way_files(&full_b, &full_o, &full_t, full_out.as_deref())?
        } else if let Some(f) = &file {
            let o_str = o.to_string_lossy();
            let t_str = t.to_string_lossy();
            scout_code::merge_branches(f, &o_str, &t_str, full_out.as_deref(), &root)?
        } else {
            anyhow::bail!("missing file path for branch merge: specify scout merge <file> --ours <branch> --theirs <branch>");
        }
    } else if let Some(f) = file {
        let full_f = if f.is_absolute() {
            f.clone()
        } else {
            root.join(f)
        };
        scout_code::merge_conflicted_file(&full_f)?
    } else {
        let status_out = std::process::Command::new("git")
            .args(["diff", "--name-only", "--diff-filter=U"])
            .current_dir(&root)
            .output();
        let mut conflicted_files = Vec::new();
        if let Ok(out) = status_out {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    conflicted_files.push(root.join(trimmed));
                }
            }
        }
        if conflicted_files.is_empty() {
            println!("No unmerged conflict files detected.");
            return Ok(ExitCode::SUCCESS);
        }
        let mut total_resolved = 0;
        let mut total_remaining = 0;
        for cf in &conflicted_files {
            if let Ok(rep) = scout_code::merge_conflicted_file(cf) {
                total_resolved += rep.conflicts_resolved;
                total_remaining += rep.conflicts_remaining;
            }
        }
        println!(
            "Processed {} conflicted files: {} conflicts resolved, {} remaining.",
            conflicted_files.len(),
            total_resolved,
            total_remaining
        );
        return Ok(if total_remaining == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    };

    if cli.json {
        println!("{}", json_out(&report)?);
    } else {
        println!("Merge report for `{}`:", report.file_path);
        println!("  Conflicts found: {}", report.conflicts_found);
        println!("  Resolved cleanly via AST: {}", report.conflicts_resolved);
        println!("  Real conflicts remaining: {}", report.conflicts_remaining);
        if report.success {
            println!("Result: All conflicts resolved successfully.");
        } else {
            println!("Result: Real conflicts left untouched for manual review.");
        }
    }

    if report.success {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}
