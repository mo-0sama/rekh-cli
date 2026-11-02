use xxhash_rust::xxh3::xxh3_64;

/// 64-bit SimHash over word 3-shingles (single words for very short text).
/// Texts that differ in a few words land within a small Hamming distance.
pub fn simhash(text: &str) -> u64 {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut weights = [0i32; 64];
    let mut add = |h: u64| {
        for (bit, w) in weights.iter_mut().enumerate() {
            *w += if (h >> bit) & 1 == 1 { 1 } else { -1 };
        }
    };
    if words.len() < 3 {
        words.iter().for_each(|w| add(xxh3_64(w.as_bytes())));
    } else {
        words
            .windows(3)
            .for_each(|w| add(xxh3_64(w.join(" ").as_bytes())));
    }
    weights.iter().enumerate().fold(
        0u64,
        |acc, (bit, &w)| if w > 0 { acc | (1 << bit) } else { acc },
    )
}

pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Groups near-duplicate texts. Returns `(representative index, group size)` in order of
/// first occurrence. Quadratic in the number of groups, so meant for chunks and items,
/// not raw log lines (use [`crate::drain`] for those).
pub fn group(texts: &[&str], max_distance: u32) -> Vec<(usize, usize)> {
    let mut groups: Vec<(usize, u64, usize)> = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        let h = simhash(text);
        match groups
            .iter_mut()
            .find(|(_, gh, _)| distance(*gh, h) <= max_distance)
        {
            Some(g) => g.2 += 1,
            None => groups.push((i, h, 1)),
        }
    }
    groups.into_iter().map(|(i, _, n)| (i, n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_duplicates_are_close() {
        let a = simhash("the quick brown fox jumps over the lazy dog near the river bank today");
        let b = simhash("the quick brown fox jumps over the lazy dog near the river bank tonight");
        let c = simhash("completely unrelated sentence about compilers and token budgets here");
        assert!(distance(a, b) < distance(a, c));
    }

    #[test]
    fn groups_identical_texts() {
        let texts = [
            "same line here ok",
            "other text entirely now",
            "same line here ok",
        ];
        assert_eq!(group(&texts, 3), vec![(0, 2), (1, 1)]);
    }
}
