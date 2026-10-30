//! A last-line guard against obviously destructive commands. It is not a sandbox:
//! callers that need isolation should run Scout inside one.

use anyhow::{bail, Result};
use regex::RegexSet;
use std::sync::OnceLock;

const DENY: &[&str] = &[
    r"\brm\s+(-[a-zA-Z]*\s+)*-[a-zA-Z]*[rR][a-zA-Z]*\s+(-[a-zA-Z]*\s+)*(/|~|\$HOME|/\*)(\s|$|;|&|\|)",
    r"\bmkfs(\.\w+)?\b",
    r":\(\)\s*\{\s*:\|:&\s*\}",
    r"\bdd\b.*\bof=/dev/",
    r">\s*/dev/(sd|nvme|disk)",
    r"\b(shutdown|reboot|halt|poweroff)\b",
    r"\bgit\s+push\b.*(--force|-f)\b",
    r"\bchmod\s+(-R\s+)?[0-7]*777\s+/(\s|$)",
];

pub fn check(command: &str) -> Result<()> {
    static SET: OnceLock<RegexSet> = OnceLock::new();
    let set = SET.get_or_init(|| RegexSet::new(DENY).unwrap());
    if set.is_match(command) {
        bail!("refused by scout policy: `{command}` looks destructive (pass --allow-unsafe to override)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn blocks_destructive() {
        for c in [
            "rm -rf /",
            "rm -rf ~",
            "sudo rm -fr / ",
            "mkfs.ext4 /dev/sda1",
            "git push --force origin main",
        ] {
            assert!(check(c).is_err(), "{c}");
        }
    }

    #[test]
    fn allows_normal_work() {
        for c in [
            "cargo test",
            "rm -rf target",
            "rm -rf ./node_modules",
            "git push origin feature",
            "dotnet build",
        ] {
            assert!(check(c).is_ok(), "{c}");
        }
    }
}
