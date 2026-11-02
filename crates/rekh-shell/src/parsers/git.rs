use super::Parsed;

pub(super) fn detect(command: &str, _output: &str) -> bool {
    let mut words = command.split_whitespace();
    words.next() == Some("git") && words.next() == Some("status")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let porcelain = re!(r"^([ MADRCUT?!]{2}) (.+)$");
    let human = re!(
        r"^\t(?:(modified|new file|deleted|renamed|typechange|both modified|both added):\s+)?(.+)$"
    );

    let mut branch = None;
    let (mut staged, mut modified, mut untracked, mut conflicts) = (0, 0, 0, 0);
    let mut facts = Vec::new();
    let mut section = "";

    for line in output.lines() {
        if let Some(b) = line.strip_prefix("## ") {
            branch = Some(b.split("...").next().unwrap_or(b).to_string());
        } else if let Some(b) = line.strip_prefix("On branch ") {
            branch = Some(b.trim().to_string());
        } else if line.starts_with("Changes to be committed") {
            section = "staged";
        } else if line.starts_with("Changes not staged") {
            section = "modified";
        } else if line.starts_with("Untracked files") {
            section = "untracked";
        } else if line.starts_with("Unmerged paths") {
            section = "conflict";
        } else if let Some(c) = human.captures(line).filter(|_| !section.is_empty()) {
            let kind = c.get(1).map_or("", |m| m.as_str());
            match section {
                "staged" => staged += 1,
                "modified" => modified += 1,
                "untracked" => untracked += 1,
                _ => conflicts += 1,
            }
            let label = if kind.is_empty() { section } else { kind };
            facts.push(format!("{label}: {}", c[2].trim()));
        } else if let Some(c) = porcelain.captures(line) {
            let xy = &c[1];
            let (x, y) = (xy.as_bytes()[0], xy.as_bytes()[1]);
            let label = if xy == "??" {
                untracked += 1;
                "untracked"
            } else if x == b'U' || y == b'U' || xy == "AA" || xy == "DD" {
                conflicts += 1;
                "conflict"
            } else {
                if x != b' ' {
                    staged += 1;
                }
                if y != b' ' {
                    modified += 1;
                }
                if x != b' ' {
                    "staged"
                } else {
                    "modified"
                }
            };
            facts.push(format!("{label}: {}", c[2].trim()));
        }
    }

    let mut parts = vec![format!("branch {}", branch.as_deref().unwrap_or("?"))];
    if staged + modified + untracked + conflicts == 0 {
        parts.push("clean".into());
    }
    for (n, what) in [
        (conflicts, "conflicts"),
        (staged, "staged"),
        (modified, "modified"),
        (untracked, "untracked"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    Parsed {
        summary: Some(parts.join(" · ")),
        facts,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    #[test]
    fn parses_porcelain() {
        let p = parse(
            "git status --porcelain -b",
            "## main...origin/main\nM  src/a.rs\n M src/b.rs\n?? notes.txt\n",
        );
        assert_eq!(
            p.summary.as_deref(),
            Some("branch main · 1 staged · 1 modified · 1 untracked")
        );
        assert_eq!(
            p.facts,
            vec![
                "staged: src/a.rs",
                "modified: src/b.rs",
                "untracked: notes.txt"
            ]
        );
    }

    #[test]
    fn parses_human_format() {
        let out = "On branch dev\nChanges not staged for commit:\n  (use \"git add <file>...\")\n\tmodified:   README.md\n\nUntracked files:\n\tnew.txt\n";
        let p = parse("git status", out);
        assert_eq!(
            p.summary.as_deref(),
            Some("branch dev · 1 modified · 1 untracked")
        );
        assert_eq!(p.facts, vec!["modified: README.md", "untracked: new.txt"]);
    }

    #[test]
    fn clean_tree() {
        let p = parse(
            "git status",
            "On branch main\nnothing to commit, working tree clean\n",
        );
        assert_eq!(p.summary.as_deref(), Some("branch main · clean"));
    }
}
