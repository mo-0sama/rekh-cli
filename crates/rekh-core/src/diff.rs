//! Unified git diff parsing and data structures.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFileChange {
    pub file: String,
    pub hunks: Vec<String>,
    pub modified_lines: Vec<u32>,
}

/// Parse unified git diff text into structured file changes and hunks.
pub fn parse_git_diff_text(text: &str) -> Vec<DiffFileChange> {
    let mut changes = Vec::new();

    let mut current_file: Option<String> = None;
    let mut current_hunks = Vec::new();
    let mut current_lines = Vec::new();
    let mut current_hunk_buf = String::new();

    for line in text.lines() {
        if line.starts_with("diff --git ") {
            if let Some(f) = current_file.take() {
                if !current_hunk_buf.is_empty() {
                    current_hunks.push(current_hunk_buf.clone());
                }
                changes.push(DiffFileChange {
                    file: f,
                    hunks: current_hunks,
                    modified_lines: current_lines,
                });
                current_hunks = Vec::new();
                current_lines = Vec::new();
                current_hunk_buf = String::new();
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 {
                current_file = Some(parts[3].trim_start_matches("b/").to_string());
            }
        } else if line.starts_with("@@") {
            if !current_hunk_buf.is_empty() {
                current_hunks.push(current_hunk_buf.clone());
                current_hunk_buf.clear();
            }
            current_hunk_buf.push_str(line);
            current_hunk_buf.push('\n');

            if let Some(plus) = line.split('+').nth(1) {
                if let Some(start_str) = plus.split([',', ' ']).next() {
                    if let Ok(l) = start_str.parse::<u32>() {
                        current_lines.push(l);
                    }
                }
            }
        } else if !current_hunk_buf.is_empty() {
            current_hunk_buf.push_str(line);
            current_hunk_buf.push('\n');
        }
    }

    if let Some(f) = current_file {
        if !current_hunk_buf.is_empty() {
            current_hunks.push(current_hunk_buf);
        }
        changes.push(DiffFileChange {
            file: f,
            hunks: current_hunks,
            modified_lines: current_lines,
        });
    }

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_git_diff_text_uncommitted_hunks() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,4 +10,5 @@ fn process() {
-    let x = 1;
+    let x = 2;
+    let y = 3;
 }
diff --git a/src/util.rs b/src/util.rs
index 3333333..4444444 100644
--- a/src/util.rs
+++ b/src/util.rs
@@ -5,2 +5,2 @@
-pub const TIMEOUT: u64 = 100;
+pub const TIMEOUT: u64 = 500;
"#;

        let changes = parse_git_diff_text(diff);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].file, "src/lib.rs");
        assert_eq!(changes[0].hunks.len(), 1);
        assert!(changes[0].hunks[0].contains("+    let y = 3;"));
        assert_eq!(changes[0].modified_lines, vec![10]);

        assert_eq!(changes[1].file, "src/util.rs");
        assert_eq!(changes[1].hunks.len(), 1);
        assert!(changes[1].hunks[0].contains("TIMEOUT: u64 = 500"));
    }

    #[test]
    fn test_parse_git_diff_text_large_hunk_not_truncated() {
        let mut large_diff = String::from("diff --git a/src/test.rs b/src/test.rs\n--- a/src/test.rs\n+++ b/src/test.rs\n@@ -1,50 +1,50 @@\n");
        for i in 1..=40 {
            large_diff.push_str(&format!("-line_{i:02}_orig_padded_code_line_with_extra_characters_to_exceed_limits;\n+line_{i:02}_mod_padded_code_line_with_extra_characters_to_exceed_limits;\n"));
        }
        let changes = parse_git_diff_text(&large_diff);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].hunks.len(), 1);
        let parsed_hunk = &changes[0].hunks[0];
        assert!(parsed_hunk.len() > 5000);
        assert!(parsed_hunk.contains("line_40_mod_padded_code_line"));
    }
}
