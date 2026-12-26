//! Which formulas are part of a circular reference.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// Every node on a dependency cycle, so the answer does not depend on where a
/// walk happens to start. Tarjan, iterative: fill-down chains can be long.
pub(crate) fn cycle_members<N: Copy + Eq + Hash>(deps: &HashMap<N, HashSet<N>>) -> HashSet<N> {
    let mut members = HashSet::new();
    // Per visited node: discovery index, lowest index reachable, on stack.
    let mut seen: HashMap<N, (usize, usize, bool)> = HashMap::new();
    let mut open: Vec<N> = Vec::new();
    let empty = HashSet::new();
    for &root in deps.keys() {
        if seen.contains_key(&root) {
            continue;
        }
        let mut walk = vec![(root, deps[&root].iter())];
        seen.insert(root, (seen.len(), seen.len(), true));
        open.push(root);
        while let Some((node, edges)) = walk.last_mut() {
            let node = *node;
            if let Some(&next) = edges.next() {
                match seen.get(&next).copied() {
                    None => {
                        let index = seen.len();
                        seen.insert(next, (index, index, true));
                        open.push(next);
                        walk.push((next, deps.get(&next).unwrap_or(&empty).iter()));
                    }
                    Some((index, _, true)) => {
                        let entry = seen.get_mut(&node).expect("visited");
                        entry.1 = entry.1.min(index);
                    }
                    Some(_) => {}
                }
                continue;
            }
            walk.pop();
            let (index, low, _) = seen[&node];
            if let Some((parent, _)) = walk.last() {
                let entry = seen.get_mut(parent).expect("visited");
                entry.1 = entry.1.min(low);
            }
            if index != low {
                continue;
            }
            let start = open.iter().rposition(|&n| n == node).expect("on stack");
            let component = open.split_off(start);
            let cyclic =
                component.len() > 1 || deps.get(&node).is_some_and(|edges| edges.contains(&node));
            for member in component {
                seen.get_mut(&member).expect("visited").2 = false;
                if cyclic {
                    members.insert(member);
                }
            }
        }
    }
    members
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nodes_on_a_cycle_are_members() {
        let graph: HashMap<u8, HashSet<u8>> = [
            (1, vec![2]),
            (2, vec![3]),
            (3, vec![1]),
            (4, vec![1]),
            (5, vec![5]),
            (6, vec![7]),
        ]
        .into_iter()
        .map(|(node, edges)| (node, edges.into_iter().collect()))
        .collect();
        assert_eq!(cycle_members(&graph), HashSet::from([1, 2, 3, 5]));
    }
}
