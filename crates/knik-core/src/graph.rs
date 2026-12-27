use std::collections::HashMap;

/// Whether the graph of `nodes` and `(from, to)` edges has no cycle (Kahn's algorithm).
pub fn is_acyclic<'a>(nodes: impl IntoIterator<Item = &'a str>, edges: &[(&'a str, &'a str)]) -> bool {
    let mut in_degree: HashMap<&str, usize> = nodes.into_iter().map(|node| (node, 0)).collect();
    let mut targets: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in edges {
        targets.entry(from).or_default().push(to);
        *in_degree.entry(to).or_default() += 1;
    }

    let mut ready: Vec<&str> = in_degree.iter().filter(|(_, degree)| **degree == 0).map(|(node, _)| *node).collect();
    let mut visited = 0;
    while let Some(node) = ready.pop() {
        visited += 1;
        for target in targets.get(node).into_iter().flatten() {
            let degree = in_degree.get_mut(target).expect("every edge target has a degree");
            *degree -= 1;
            if *degree == 0 {
                ready.push(target);
            }
        }
    }
    visited == in_degree.len()
}

#[cfg(test)]
mod tests {
    use super::is_acyclic;

    #[test]
    fn finds_cycles() {
        assert!(is_acyclic([], &[]));
        assert!(is_acyclic(["a", "b", "c"], &[("a", "b"), ("a", "c"), ("b", "c")]));
        assert!(!is_acyclic(["a", "b", "c"], &[("a", "b"), ("b", "c"), ("c", "b")]));
        assert!(!is_acyclic(["a"], &[("a", "a")]));
    }
}
