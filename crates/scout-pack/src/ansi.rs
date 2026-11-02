use regex::Regex;
use std::sync::OnceLock;

/// Strips ANSI escapes and resolves carriage-return progress redraws to what was last shown.
pub fn clean(text: &str) -> String {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    let re = ANSI.get_or_init(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[()][A-Za-z0-9]")
            .expect("valid regex literal")
    });
    let stripped = re.replace_all(text, "");
    stripped
        .lines()
        .map(|line| {
            line.rsplit('\r')
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn strips_color_codes() {
        assert_eq!(clean("\x1b[31merror\x1b[0m: boom"), "error: boom");
    }

    #[test]
    fn keeps_last_progress_frame() {
        assert_eq!(clean("10%\r50%\r100%\nnext"), "100%\nnext");
    }
}
