use scout_core::{Brief, Item};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use xxhash_rust::xxh3::xxh3_64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionSnapshot {
    pub title: String,
    pub stable: bool,
    pub item_hashes: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BriefSnapshot {
    pub sections: Vec<SectionSnapshot>,
}

impl BriefSnapshot {
    pub fn from_brief(brief: &Brief) -> Self {
        let sections = brief
            .sections
            .iter()
            .map(|s| SectionSnapshot {
                title: s.title.clone(),
                stable: s.stable,
                item_hashes: s
                    .items
                    .iter()
                    .map(|it| xxh3_64(it.text.as_bytes()))
                    .collect(),
            })
            .collect();
        Self { sections }
    }
}

/// Applies delta reduction against `prev_snapshot`.
/// - An unchanged section renders as one line, `## <title> (unchanged)`, with no items.
/// - A changed section renders only new or changed items, plus `(N unchanged omitted)`.
/// - The stats line and the title stay.
pub fn apply_delta(brief: &mut Brief, prev_snapshot: &BriefSnapshot) {
    let mut prev_map: HashMap<&str, (&SectionSnapshot, HashSet<u64>)> = HashMap::new();
    for sec in &prev_snapshot.sections {
        let hashes: HashSet<u64> = sec.item_hashes.iter().copied().collect();
        prev_map.insert(&sec.title, (sec, hashes));
    }

    for section in &mut brief.sections {
        if let Some((prev_sec, prev_hashes)) = prev_map.get(section.title.as_str()) {
            let curr_hashes: Vec<u64> = section
                .items
                .iter()
                .map(|it| xxh3_64(it.text.as_bytes()))
                .collect();

            if curr_hashes == prev_sec.item_hashes {
                // Completely unchanged section renders as one line with no items
                section.title = format!("{} (unchanged)", section.title);
                section.items.clear();
                section.elided = 0;
                section.handle = None;
            } else {
                // Partially changed section renders only new/changed items + (N unchanged omitted)
                let mut new_items = Vec::new();
                let mut omitted_count = 0;

                for item in section.items.drain(..) {
                    let hash = xxh3_64(item.text.as_bytes());
                    if prev_hashes.contains(&hash) {
                        omitted_count += 1;
                    } else {
                        new_items.push(item);
                    }
                }

                if omitted_count > 0 {
                    new_items.push(Item::new(
                        format!("({} unchanged omitted)", omitted_count),
                        1.0,
                    ));
                }

                section.items = new_items;
            }
        }
    }

    // Recompute packed tokens with the new rendered markdown
    brief.stats.packed_tokens = crate::tokens::count(&crate::render_markdown(brief));
}

#[cfg(test)]
mod tests {
    use super::*;
    use scout_core::Section;

    #[test]
    fn test_delta_brief_reduction() {
        let mut sec_ws = Section::new("Workspace", true);
        sec_ws.items.push(Item::pinned(
            "repo `Orchestrator` · branch `main` @ a1b2c3d · 0 changed files",
        ));

        let mut sec_run = Section::new("$ cargo test · exit 0 · 1.2s", false);
        for i in 0..20 {
            sec_run.items.push(Item::new(
                format!("test suite result fact #{} with detailed context line", i),
                5.0,
            ));
        }

        let brief1 = crate::assemble(
            "test task",
            vec![sec_ws.clone(), sec_run.clone()],
            5000,
            4000,
            100,
        );
        let snapshot = BriefSnapshot::from_brief(&brief1);

        let mut brief2 = crate::assemble(
            "test task",
            vec![sec_ws.clone(), sec_run.clone()],
            5000,
            4000,
            100,
        );
        apply_delta(&mut brief2, &snapshot);
        let md2 = crate::render_markdown(&brief2);

        println!(
            "Original tokens: {}, Delta tokens: {}",
            brief1.stats.packed_tokens, brief2.stats.packed_tokens
        );

        assert!(md2.contains("Workspace (unchanged)"));
        assert!(md2.contains("$ cargo test · exit 0 · 1.2s (unchanged)"));

        // Must be at least 70% smaller (<= 30% of original tokens)
        let reduction =
            1.0 - (brief2.stats.packed_tokens as f64 / brief1.stats.packed_tokens as f64);
        println!("Delta reduction: {:.1}%", reduction * 100.0);
        assert!(
            reduction >= 0.70,
            "Delta brief must be at least 70% smaller, was {:.1}%",
            reduction * 100.0
        );
    }

    #[test]
    fn test_delta_one_item_change_shows_exactly_that_item() {
        let mut sec = Section::new("Findings", false);
        for i in 0..10 {
            sec.items
                .push(Item::new(format!("existing finding fact #{}", i), 2.0));
        }

        let brief1 = crate::assemble("find facts", vec![sec.clone()], 2000, 2000, 50);
        let snap1 = BriefSnapshot::from_brief(&brief1);

        // Turn 2 has 1 new item added and the 10 existing items
        let mut sec2 = sec.clone();
        sec2.items
            .push(Item::new("Brand new unique finding #999", 5.0));

        let mut brief2 = crate::assemble("find facts", vec![sec2], 2000, 2000, 50);
        apply_delta(&mut brief2, &snap1);
        let md2 = crate::render_markdown(&brief2);

        assert!(
            md2.contains("Brand new unique finding #999"),
            "Must show the new item"
        );
        assert!(
            md2.contains("(10 unchanged omitted)"),
            "Must omit unchanged items"
        );
        assert!(
            !md2.contains("existing finding fact #0"),
            "Must not show unchanged items"
        );
    }
}
