//! Drain: online log parsing with a fixed-depth tree (He et al., ICWS 2017).
//!
//! Lines are grouped by token count and first token, then matched to the most similar
//! template in that group. Differing positions become the wildcard `<*>`, so
//! `connected to 10.0.0.1 in 12ms` and `connected to 10.0.0.7 in 9ms` share one template.

use std::collections::HashMap;

pub const WILDCARD: &str = "<*>";

#[derive(Debug, Clone)]
pub struct Cluster {
    pub template: Vec<String>,
    pub count: usize,
    /// Index of the first line that formed this cluster.
    pub first_line: usize,
    /// The first concrete line, useful when count is 1 or a real example helps.
    pub example: String,
}

impl Cluster {
    pub fn template_text(&self) -> String {
        self.template.join(" ")
    }
}

pub struct Drain {
    similarity: f32,
    groups: HashMap<(usize, String), Vec<usize>>,
    clusters: Vec<Cluster>,
}

impl Drain {
    /// `similarity` is the fraction of matching tokens needed to join a cluster (0.4–0.6 is typical).
    pub fn new(similarity: f32) -> Self {
        Self {
            similarity,
            groups: HashMap::new(),
            clusters: Vec::new(),
        }
    }

    /// Adds a line and returns the id of the cluster it joined.
    pub fn add(&mut self, line_no: usize, line: &str) -> usize {
        let tokens: Vec<String> = line.split_whitespace().map(mask).collect();
        let key = (tokens.len(), tokens.first().cloned().unwrap_or_default());
        let members = self.groups.entry(key).or_default();

        let best = members
            .iter()
            .map(|&id| (id, similarity(&self.clusters[id].template, &tokens)))
            .filter(|&(_, sim)| sim >= self.similarity)
            .max_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((id, _)) = best {
            let cluster = &mut self.clusters[id];
            for (slot, tok) in cluster.template.iter_mut().zip(&tokens) {
                if slot != tok {
                    *slot = WILDCARD.to_string();
                }
            }
            cluster.count += 1;
            return id;
        }

        let id = self.clusters.len();
        self.clusters.push(Cluster {
            template: tokens,
            count: 1,
            first_line: line_no,
            example: line.trim().to_string(),
        });
        members.push(id);
        id
    }

    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }
}

/// Tokens carrying digits (ids, times, addresses, counts) are variables up front.
fn mask(tok: &str) -> String {
    if tok.chars().any(|c| c.is_ascii_digit()) {
        WILDCARD.to_string()
    } else {
        tok.to_string()
    }
}

fn similarity(template: &[String], tokens: &[String]) -> f32 {
    if tokens.is_empty() {
        return 1.0;
    }
    let same = template
        .iter()
        .zip(tokens)
        .filter(|(a, b)| a == b && a.as_str() != WILDCARD)
        .count();
    let wild = template.iter().filter(|t| t.as_str() == WILDCARD).count();
    // Wildcards count half: they matched before but carry no evidence now.
    (same as f32 + wild as f32 * 0.5) / tokens.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_lines_that_differ_in_variables() {
        let mut d = Drain::new(0.5);
        let a = d.add(0, "GET /api/users 200 in 12ms");
        let b = d.add(1, "GET /api/orders 200 in 9ms");
        let c = d.add(2, "worker started");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(d.clusters()[a].count, 2);
        assert_eq!(d.clusters()[a].template_text(), "GET <*> <*> in <*>");
    }
}
