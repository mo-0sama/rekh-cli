//! Prompt-cache alignment: the immutable prefix (Workspace, Repo Map, Type Shapes, other
//! stable sections) is ordered deterministically and placed before the dynamic suffix
//! (diagnostics, deltas), so the prefix stays byte-identical across turns.

use scout_core::Section;
use std::cmp::Ordering;

fn stable_priority(s: &Section) -> u8 {
    if s.title.contains("Workspace") {
        0
    } else if s.title.contains("Repo Map") || s.title.contains("Map") {
        1
    } else if s.title.contains("Type Shapes") {
        2
    } else {
        3
    }
}

/// Stable-sorts `sections` into `[stable by priority..., dynamic in original order...]`.
pub fn align_for_cache(sections: &mut [Section]) {
    sections.sort_by(|a, b| match (a.stable, b.stable) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (true, true) => stable_priority(a).cmp(&stable_priority(b)),
        (false, false) => Ordering::Equal,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_prefix_is_ordered_and_dynamic_suffix_keeps_order() {
        let mut v = vec![
            Section::new("Diagnostics", false),
            Section::new("Other rules", true),
            Section::new("Repo Map", true),
            Section::new("Delta", false),
            Section::new("Workspace", true),
        ];
        align_for_cache(&mut v);
        let titles: Vec<&str> = v.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Workspace",
                "Repo Map",
                "Other rules",
                "Diagnostics",
                "Delta"
            ]
        );
    }
}
