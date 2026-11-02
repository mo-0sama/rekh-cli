//! Stack traces and logs: drop framework frames and repeated traces before templating.

use regex::Regex;
use std::sync::OnceLock;

fn frame_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"^\s+(at\s+\S.*|File ".*", line \d+(, in .*)?|\d+:\s+\S.*|\.\.\. \d+ more)$"#)
            .expect("frame regex")
    })
}

const LIB_MARKERS: &[&str] = &[
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "org.springframework",
    "org.apache",
    "io.netty",
    "node_modules",
    "node:internal",
    "site-packages",
    "/lib/python",
    "/rustc/",
    "core::",
    "std::",
    "tokio::",
    "futures",
    "<unknown>",
    "reflect.",
    "kotlin.",
    "kotlinx.",
];

fn is_library(line: &str) -> bool {
    LIB_MARKERS.iter().any(|m| line.contains(m))
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Collapse runs of framework frames and repeated identical traces.
pub fn collapse_stack_traces(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut seen_blocks: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !frame_re().is_match(lines[i]) {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        // Python prints the source line after each File frame: keep it with its frame.
        let mut j = i;
        let mut units: Vec<String> = Vec::new();
        while j < lines.len() {
            if frame_re().is_match(lines[j]) {
                let mut unit = lines[j].to_string();
                if lines[j].trim_start().starts_with("File ")
                    && j + 1 < lines.len()
                    && !frame_re().is_match(lines[j + 1])
                    && lines[j + 1].starts_with("    ")
                {
                    unit.push('\n');
                    unit.push_str(lines[j + 1]);
                    j += 1;
                }
                units.push(unit);
                j += 1;
            } else {
                break;
            }
        }
        let indent = indent_of(&units[0]).to_string();
        let mut collapsed: Vec<String> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let flush = |pending: &mut Vec<String>, collapsed: &mut Vec<String>| {
            if pending.len() >= 2 {
                collapsed.push(format!("{indent}… {} library frames", pending.len()));
            } else {
                collapsed.append(pending);
            }
            pending.clear();
        };
        for u in units {
            if is_library(&u) {
                pending.push(u);
            } else {
                flush(&mut pending, &mut collapsed);
                collapsed.push(u);
            }
        }
        flush(&mut pending, &mut collapsed);
        let joined = collapsed.join("\n");
        if collapsed.len() >= 2 && seen_blocks.contains(&joined) {
            out.push(format!("{indent}… (same stack trace as above)"));
        } else {
            seen_blocks.push(joined);
            out.extend(collapsed);
        }
        i = j;
    }
    out.join("\n")
}

/// Many lines that start with a timestamp or level marker.
pub fn looks_like_log(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^\[?(\d{4}-\d{2}-\d{2}|\d{2}:\d{2}:\d{2}|(?i:trace|debug|info|warn|warning|error|fatal)\b)").expect("log regex")
    });
    let lines: Vec<&str> = text.lines().take(200).collect();
    lines.len() >= 20
        && lines.iter().filter(|l| re.is_match(l.trim_start())).count() * 3 >= lines.len()
}
