//! `slice` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Slice {
        target,
        var,
        forward,
        callers,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let (path_str, line_str) = target
        .split_once(':')
        .ok_or_else(|| anyhow!("target must be path:line"))?;
    let line_num: usize = line_str
        .parse()
        .map_err(|_| anyhow!("invalid line number"))?;
    let full_path = root.join(path_str);
    let mut res = if forward {
        scout_code::forward_slice_file(&full_path, line_num, var.as_deref())?
    } else {
        scout_code::backward_slice_file(&full_path, line_num, var.as_deref())?
    };
    if callers {
        if let Ok(store) = Store::open(&root) {
            res = scout_code::attach_caller_slices(store.conn(), &root, res)?;
        }
    }
    if cli.json {
        println!("{}", json_out(&res)?);
    } else {
        let mode_label = if forward {
            "Forward Slice"
        } else {
            "Backward Slice"
        };
        println!(
            "### {} `{}` (line {} -> {} kept)\n```{}\n{}\n```",
            mode_label,
            res.function_name,
            line_num,
            res.kept_lines_count,
            scout_core::Lang::from_path(&full_path),
            res.sliced_text
        );
    }
    Ok(ExitCode::SUCCESS)
}
