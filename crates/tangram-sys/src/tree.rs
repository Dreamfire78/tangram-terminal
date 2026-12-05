//! Builds a parent/child tree from a flat process list.

use crate::ProcessInfo;
use std::collections::HashMap;

/// Tree over indices into the list it was built from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProcessTree {
    /// `children[i]` = indices of the children of process `i`, sorted by PID.
    pub children: Vec<Vec<usize>>,
    /// Indices without (usable) parent, sorted by PID.
    pub roots: Vec<usize>,
}

impl ProcessTree {
    /// Pre-order walk as `(index, depth)`; roots have depth 0.
    pub fn flatten(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::with_capacity(self.children.len());
        let mut stack: Vec<(usize, usize)> = self.roots.iter().rev().map(|&i| (i, 0)).collect();
        while let Some((i, d)) = stack.pop() {
            out.push((i, d));
            for &c in self.children[i].iter().rev() {
                stack.push((c, d + 1));
            }
        }
        out
    }

    /// `index` and all its descendants, deepest first (children before parents), `index` itself last.
    pub fn post_order(&self, index: usize) -> Vec<usize> {
        let mut pre = Vec::new();
        let mut stack = vec![index];
        while let Some(i) = stack.pop() {
            pre.push(i);
            stack.extend(self.children[i].iter().copied());
        }
        pre.reverse();
        pre
    }
}

/// Builds the tree. A process becomes a root if its parent is missing, is itself, started after it (PID reuse on
/// Windows), or if the parent links form a cycle (the process with the lowest PID of the cycle becomes a root).
pub fn build_tree(procs: &[ProcessInfo]) -> ProcessTree {
    let n = procs.len();
    let by_pid: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let mut parent: Vec<Option<usize>> = procs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let pp = by_pid.get(&p.parent_pid?).copied()?;
            if pp == i {
                return None;
            }
            let (a, b) = (procs[pp].start_time, p.start_time);
            if a != 0 && b != 0 && a > b {
                return None; // "parent" is younger than the child: reused PID
            }
            Some(pp)
        })
        .collect();

    // Break cycles: walk up from every node; reaching a node of the current walk again means a cycle.
    let mut state = vec![0u8; n]; // 0 unvisited, 1 on current walk, 2 done
    for start in 0..n {
        let mut walk: Vec<usize> = Vec::new();
        let mut cur = Some(start);
        while let Some(c) = cur {
            if state[c] == 2 {
                break;
            }
            if state[c] == 1 {
                if let Some(pos) = walk.iter().position(|&w| w == c)
                    && let Some(&cut) = walk[pos..].iter().min_by_key(|&&w| procs[w].pid)
                {
                    parent[cut] = None;
                }
                break;
            }
            state[c] = 1;
            walk.push(c);
            cur = parent[c];
        }
        for w in walk {
            state[w] = 2;
        }
    }

    let mut children = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, p) in parent.iter().enumerate() {
        match p {
            Some(pp) => children[*pp].push(i),
            None => roots.push(i),
        }
    }
    let key = |i: &usize| procs[*i].pid;
    roots.sort_by_key(key);
    for c in &mut children {
        c.sort_by_key(key);
    }
    ProcessTree { children, roots }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: Option<u32>, start: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: parent,
            name: format!("p{pid}"),
            cpu_percent: 0.0,
            memory_bytes: 0,
            user: None,
            command: String::new(),
            start_time: start,
            threads: None,
        }
    }

    fn pids(procs: &[ProcessInfo], t: &ProcessTree) -> Vec<(u32, usize)> {
        t.flatten()
            .into_iter()
            .map(|(i, d)| (procs[i].pid, d))
            .collect()
    }

    #[test]
    fn builds_tree_with_orphans() {
        let procs = vec![
            p(1, None, 10),
            p(5, Some(1), 20),
            p(3, Some(1), 20),
            p(7, Some(5), 30),
            p(9, Some(999), 30), // orphan: parent missing
        ];
        let t = build_tree(&procs);
        assert_eq!(
            pids(&procs, &t),
            vec![(1, 0), (3, 1), (5, 1), (7, 2), (9, 0)]
        );
    }

    #[test]
    fn cycle_and_self_parent() {
        let procs = vec![
            p(2, Some(3), 0),
            p(3, Some(4), 0),
            p(4, Some(2), 0),
            p(8, Some(8), 0),
        ];
        let t = build_tree(&procs);
        // Cycle 2->3->4->2 is cut at the lowest PID (2); 8 is a root.
        assert_eq!(t.flatten().len(), 4);
        assert_eq!(pids(&procs, &t), vec![(2, 0), (4, 1), (3, 2), (8, 0)]);
    }

    #[test]
    fn reused_pid_is_not_parent() {
        let procs = vec![p(1, None, 500), p(2, Some(1), 100)];
        let t = build_tree(&procs);
        assert_eq!(t.roots.len(), 2);
    }

    #[test]
    fn post_order_children_first() {
        let procs = vec![
            p(1, None, 0),
            p(2, Some(1), 0),
            p(3, Some(2), 0),
            p(4, Some(1), 0),
        ];
        let t = build_tree(&procs);
        let order: Vec<u32> = t.post_order(0).into_iter().map(|i| procs[i].pid).collect();
        assert_eq!(order.last(), Some(&1));
        let pos = |x| order.iter().position(|&v| v == x).unwrap_or(usize::MAX);
        assert!(pos(3) < pos(2) && pos(2) < pos(1) && pos(4) < pos(1));
        assert_eq!(order.len(), 4);
    }
}
