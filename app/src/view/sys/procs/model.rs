//! The process list without drawing: sorting, filter, tree with collapsed branches and the
//! selection (kept by PID across refreshes).

use std::cmp::Ordering;
use std::collections::HashSet;

use tangram_layout::ProcSort;
use tangram_sys::{ProcessInfo, ProcessTree, build_tree};

/// One visible row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Row {
    /// Index into the process list.
    pub idx: usize,
    /// Nesting depth (0 outside the tree view).
    pub depth: usize,
    /// The process has children (tree view only).
    pub kids: bool,
    /// Its branch is open (tree view only).
    pub open: bool,
}

pub(crate) struct ProcModel {
    procs: Vec<ProcessInfo>,
    tree: ProcessTree,
    rows: Vec<Row>,
    pub sort: ProcSort,
    pub descending: bool,
    /// A memory value of 0 means "not readable" (processes of a Windows machine); on Linux 0 is a
    /// real value (kernel threads).
    zero_is_unreadable: bool,
    /// Tree view requested (it only applies in the detailed view without a filter).
    pub as_tree: bool,
    /// Detailed view.
    pub detailed: bool,
    filter: String,
    collapsed: HashSet<u32>,
    selected: Option<u32>,
    /// The selected row should be scrolled into view.
    pub reveal: bool,
}

impl ProcModel {
    pub fn new(
        sort: ProcSort,
        descending: bool,
        as_tree: bool,
        detailed: bool,
        zero_is_unreadable: bool,
    ) -> Self {
        Self {
            procs: Vec::new(),
            tree: ProcessTree {
                children: Vec::new(),
                roots: Vec::new(),
            },
            rows: Vec::new(),
            sort,
            descending,
            zero_is_unreadable,
            as_tree,
            detailed,
            filter: String::new(),
            collapsed: HashSet::new(),
            selected: None,
            reveal: false,
        }
    }

    /// New snapshot. The selection stays on its PID; a PID that is gone clears it.
    pub fn set_procs(&mut self, procs: Vec<ProcessInfo>) {
        self.procs = procs;
        self.tree = build_tree(&self.procs);
        if let Some(pid) = self.selected
            && !self.procs.iter().any(|p| p.pid == pid)
        {
            self.selected = None;
        }
        self.collapsed
            .retain(|pid| self.procs.iter().any(|p| p.pid == *pid));
        self.rebuild();
    }

    /// Whether the memory value of `p` is not readable (shown as a dash, sorted last).
    pub fn memory_unreadable(&self, p: &ProcessInfo) -> bool {
        self.zero_is_unreadable && p.memory_bytes == 0
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn total(&self) -> usize {
        self.procs.len()
    }

    pub fn row(&self, i: usize) -> Option<(Row, &ProcessInfo)> {
        let r = *self.rows.get(i)?;
        Some((r, self.procs.get(r.idx)?))
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn set_filter(&mut self, text: &str) {
        if self.filter != text {
            self.filter = text.to_owned();
            self.rebuild();
        }
    }

    /// Whether the rows form a tree (tree view, detailed, without filter).
    pub fn is_tree(&self) -> bool {
        self.as_tree && self.detailed && self.filter.trim().is_empty()
    }

    pub fn set_detailed(&mut self, on: bool) {
        self.detailed = on;
        self.rebuild();
    }

    pub fn set_sort(&mut self, sort: ProcSort, descending: bool) {
        self.sort = sort;
        self.descending = descending;
        self.rebuild();
    }

    pub fn set_as_tree(&mut self, on: bool) {
        self.as_tree = on;
        self.rebuild();
    }

    /// Click on a column head: the same column flips the direction, another starts ascending
    /// (numbers and times descending: the big ones are what one looks for).
    pub fn click_column(&mut self, col: ProcSort) {
        if self.sort == col {
            self.descending = !self.descending;
        } else {
            self.sort = col;
            self.descending = matches!(
                col,
                ProcSort::Cpu | ProcSort::Memory | ProcSort::Threads | ProcSort::Started
            );
        }
        self.rebuild();
    }

    // ----- selection -----------------------------------------------------------------------

    pub fn selected(&self) -> Option<u32> {
        self.selected
    }

    pub fn selected_proc(&self) -> Option<&ProcessInfo> {
        let pid = self.selected?;
        self.procs.iter().find(|p| p.pid == pid)
    }

    pub fn select(&mut self, pid: Option<u32>) {
        self.selected = pid;
    }

    pub fn is_selected(&self, pid: u32) -> bool {
        self.selected == Some(pid)
    }

    /// Row of the selected process, if visible.
    pub fn selected_row(&self) -> Option<usize> {
        let pid = self.selected?;
        self.rows
            .iter()
            .position(|r| self.procs.get(r.idx).is_some_and(|p| p.pid == pid))
    }

    /// Moves the selection by `delta` rows (from the first row if nothing is selected).
    pub fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }
        let cur = self.selected_row();
        let last = self.rows.len() as isize - 1;
        let next = match cur {
            Some(c) => (c as isize + delta).clamp(0, last),
            None if delta < 0 => last,
            None => 0,
        };
        self.select_row(next as usize);
    }

    pub fn select_row(&mut self, i: usize) {
        if let Some((_, p)) = self.row(i) {
            self.selected = Some(p.pid);
            self.reveal = true;
        }
    }

    // ----- tree ------------------------------------------------------------------------------

    /// Opens or closes the branch of `pid`.
    pub fn toggle(&mut self, pid: u32) {
        if !self.collapsed.remove(&pid) {
            self.collapsed.insert(pid);
        }
        self.rebuild();
    }

    /// Opens (`open`) or closes the branch of the selected process; returns whether that
    /// changed anything.
    pub fn set_open(&mut self, pid: u32, open: bool) -> bool {
        let Some(row) = self
            .rows
            .iter()
            .find(|r| self.procs.get(r.idx).is_some_and(|p| p.pid == pid))
        else {
            return false;
        };
        if !row.kids || row.open == open {
            return false;
        }
        self.toggle(pid);
        true
    }

    /// The row of the parent of the selected process (for "Left" on a closed branch).
    pub fn parent_row(&self) -> Option<usize> {
        if !self.is_tree() {
            return None;
        }
        let i = self.selected_row()?;
        let depth = self.rows.get(i)?.depth;
        (0..i).rev().find(|&j| self.rows[j].depth + 1 == depth)
    }

    /// The process and all its descendants (the tree is the one of the whole list, not of the
    /// filter), the process itself last.
    pub fn subtree(&self, pid: u32) -> Vec<&ProcessInfo> {
        let Some(i) = self.procs.iter().position(|p| p.pid == pid) else {
            return Vec::new();
        };
        self.tree
            .post_order(i)
            .into_iter()
            .filter_map(|j| self.procs.get(j))
            .collect()
    }

    // ----- building ----------------------------------------------------------------------------

    fn matches(&self, p: &ProcessInfo) -> bool {
        let f = self.filter.trim();
        if f.is_empty() {
            return true;
        }
        let f = f.to_lowercase();
        p.name.to_lowercase().contains(&f)
            || p.pid.to_string().contains(&f)
            || p.command.to_lowercase().contains(&f)
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        if self.is_tree() {
            let mut roots = self.tree.roots.clone();
            self.sort_indices(&mut roots);
            // Explicit stack: depth of the tree is not bounded.
            let mut stack: Vec<(usize, usize)> =
                roots.into_iter().rev().map(|i| (i, 0usize)).collect();
            while let Some((i, depth)) = stack.pop() {
                let Some(p) = self.procs.get(i) else {
                    continue;
                };
                let kids = self.tree.children.get(i).is_some_and(|c| !c.is_empty());
                let open = kids && !self.collapsed.contains(&p.pid);
                rows.push(Row {
                    idx: i,
                    depth,
                    kids,
                    open,
                });
                if open {
                    let mut ch = self.tree.children[i].clone();
                    self.sort_indices(&mut ch);
                    stack.extend(ch.into_iter().rev().map(|c| (c, depth + 1)));
                }
            }
        } else {
            let mut idx: Vec<usize> = (0..self.procs.len())
                .filter(|&i| self.matches(&self.procs[i]))
                .collect();
            self.sort_indices(&mut idx);
            rows = idx
                .into_iter()
                .map(|idx| Row {
                    idx,
                    depth: 0,
                    kids: false,
                    open: false,
                })
                .collect();
        }
        self.rows = rows;
    }

    fn sort_indices(&self, idx: &mut [usize]) {
        idx.sort_by(|&a, &b| {
            let (pa, pb) = (&self.procs[a], &self.procs[b]);
            if self.sort == ProcSort::Memory
                && self.memory_unreadable(pa) != self.memory_unreadable(pb)
            {
                // Unreadable values are no measurements: always at the end, in either direction.
                return if self.memory_unreadable(pb) {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let o = compare(pa, pb, self.sort);
            let o = if self.descending { o.reverse() } else { o };
            o.then(pa.pid.cmp(&pb.pid))
        });
    }
}

fn compare(a: &ProcessInfo, b: &ProcessInfo, by: ProcSort) -> Ordering {
    match by {
        ProcSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        ProcSort::Pid => a.pid.cmp(&b.pid),
        ProcSort::Cpu => a.cpu_percent.total_cmp(&b.cpu_percent),
        ProcSort::Memory => a.memory_bytes.cmp(&b.memory_bytes),
        ProcSort::User => lower(&a.user).cmp(&lower(&b.user)),
        ProcSort::Command => a.command.to_lowercase().cmp(&b.command.to_lowercase()),
        ProcSort::Started => a.start_time.cmp(&b.start_time),
        ProcSort::Threads => a.threads.cmp(&b.threads),
        ProcSort::Parent => a.parent_pid.cmp(&b.parent_pid),
    }
}

fn lower(s: &Option<String>) -> String {
    s.as_deref().unwrap_or("").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: Option<u32>, name: &str, cpu: f32, mem: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: parent,
            name: name.to_owned(),
            cpu_percent: cpu,
            memory_bytes: mem,
            user: None,
            command: format!("C:\\bin\\{name}.exe --flag"),
            start_time: 1000 + u64::from(pid),
            threads: Some(pid),
        }
    }

    fn sample() -> Vec<ProcessInfo> {
        vec![
            p(1, None, "init", 0.0, 10),
            p(10, Some(1), "Zeta", 5.0, 300),
            p(11, Some(1), "alpha", 9.0, 200),
            p(20, Some(10), "child", 1.0, 100),
            p(30, None, "other", 2.0, 400),
        ]
    }

    fn pids(m: &ProcModel) -> Vec<u32> {
        (0..m.len())
            .filter_map(|i| m.row(i).map(|r| r.1.pid))
            .collect()
    }

    #[test]
    fn sorts_by_column_in_both_directions() {
        let mut m = ProcModel::new(ProcSort::Name, false, false, true, false);
        m.set_procs(sample());
        assert_eq!(pids(&m), [11, 20, 1, 30, 10], "names without case");
        m.click_column(ProcSort::Name);
        assert_eq!(pids(&m), [10, 30, 1, 20, 11]);
        m.click_column(ProcSort::Cpu);
        assert!(m.descending, "numbers start with the biggest");
        assert_eq!(pids(&m), [11, 10, 30, 20, 1]);
        m.click_column(ProcSort::Cpu);
        assert_eq!(pids(&m), [1, 20, 30, 10, 11]);
        m.click_column(ProcSort::Pid);
        assert!(!m.descending);
        assert_eq!(pids(&m), [1, 10, 11, 20, 30]);
    }

    #[test]
    fn unreadable_memory_sorts_to_the_end_in_both_directions() {
        let mut list = sample();
        list[1].memory_bytes = 0; // pid 10: not readable
        let mut m = ProcModel::new(ProcSort::Memory, true, false, true, true);
        m.set_procs(list.clone());
        assert_eq!(pids(&m), [30, 11, 20, 1, 10]);
        m.click_column(ProcSort::Memory);
        assert!(!m.descending);
        assert_eq!(pids(&m), [1, 20, 11, 30, 10]);
        // Linux: 0 is a real value (kernel thread) and sorts like any other.
        let mut m = ProcModel::new(ProcSort::Memory, false, false, true, false);
        m.set_procs(list);
        assert!(!m.memory_unreadable(&sample()[1]));
        assert_eq!(pids(&m), [10, 1, 20, 11, 30]);
    }

    #[test]
    fn equal_values_fall_back_to_the_pid() {
        let mut list = sample();
        for q in &mut list {
            q.memory_bytes = 7;
        }
        let mut m = ProcModel::new(ProcSort::Memory, true, false, true, false);
        m.set_procs(list);
        assert_eq!(pids(&m), [1, 10, 11, 20, 30]);
    }

    #[test]
    fn filter_matches_name_pid_and_command() {
        let mut m = ProcModel::new(ProcSort::Pid, false, false, true, false);
        m.set_procs(sample());
        m.set_filter("ALPHA");
        assert_eq!(pids(&m), [11]);
        m.set_filter("20");
        assert_eq!(pids(&m), [20]);
        m.set_filter("bin\\oth");
        assert_eq!(pids(&m), [30], "command line");
        m.set_filter("nothing");
        assert!(m.len() == 0 && m.total() == 5);
        m.set_filter("");
        assert_eq!(m.len(), 5);
    }

    #[test]
    fn tree_sorts_within_each_level_and_collapses() {
        let mut m = ProcModel::new(ProcSort::Name, false, true, true, false);
        m.set_procs(sample());
        assert!(m.is_tree());
        // Roots: init, other; below init: alpha, Zeta; below Zeta: child.
        assert_eq!(pids(&m), [1, 11, 10, 20, 30]);
        let depths: Vec<usize> = (0..m.len())
            .filter_map(|i| m.row(i).map(|r| r.0.depth))
            .collect();
        assert_eq!(depths, [0, 1, 1, 2, 0]);
        m.toggle(10);
        assert_eq!(pids(&m), [1, 11, 10, 30]);
        assert_eq!(m.row(2).map(|r| (r.0.kids, r.0.open)), Some((true, false)));
        m.toggle(1);
        assert_eq!(pids(&m), [1, 30]);
        // Descending flips every level on its own.
        m.toggle(1);
        m.toggle(10);
        m.click_column(ProcSort::Name);
        assert_eq!(pids(&m), [30, 1, 10, 20, 11]);
    }

    #[test]
    fn filter_turns_the_tree_into_a_flat_list() {
        let mut m = ProcModel::new(ProcSort::Pid, false, true, true, false);
        m.set_procs(sample());
        m.set_filter("child");
        assert!(!m.is_tree());
        assert_eq!(pids(&m), [20]);
        assert_eq!(m.row(0).map(|r| r.0.depth), Some(0));
        m.set_filter("");
        assert!(m.is_tree());
    }

    #[test]
    fn selection_follows_the_pid_across_refreshes() {
        let mut m = ProcModel::new(ProcSort::Cpu, true, false, true, false);
        m.set_procs(sample());
        m.select(Some(10));
        assert_eq!(m.selected_row(), Some(1));
        // The load changes: the row moves, the selection stays with the process.
        let mut next = sample();
        next[1].cpu_percent = 50.0;
        m.set_procs(next);
        assert_eq!(m.selected(), Some(10));
        assert_eq!(m.selected_row(), Some(0));
        // The process ends: the selection is gone.
        let mut gone = sample();
        gone.retain(|q| q.pid != 10);
        m.set_procs(gone);
        assert_eq!(m.selected(), None);
    }

    #[test]
    fn selection_is_kept_while_collapsed_into_a_hidden_row() {
        let mut m = ProcModel::new(ProcSort::Pid, false, true, true, false);
        m.set_procs(sample());
        m.select(Some(20));
        m.toggle(10);
        assert_eq!(m.selected(), Some(20), "the PID is kept");
        assert_eq!(m.selected_row(), None, "but its row is hidden");
        m.toggle(10);
        assert_eq!(m.selected_row(), Some(2));
    }

    #[test]
    fn keyboard_moves_clamp_at_the_ends() {
        let mut m = ProcModel::new(ProcSort::Pid, false, false, true, false);
        m.set_procs(sample());
        m.move_selection(1);
        assert_eq!(m.selected(), Some(1));
        m.move_selection(-1);
        assert_eq!(m.selected(), Some(1));
        m.move_selection(99);
        assert_eq!(m.selected(), Some(30));
    }

    #[test]
    fn subtree_lists_descendants_first() {
        let mut m = ProcModel::new(ProcSort::Pid, false, true, true, false);
        m.set_procs(sample());
        let s: Vec<u32> = m.subtree(1).iter().map(|q| q.pid).collect();
        assert_eq!(s.last(), Some(&1));
        assert_eq!(s.len(), 4);
        assert!(m.subtree(999).is_empty());
    }

    #[test]
    fn open_and_close_a_branch() {
        let mut m = ProcModel::new(ProcSort::Pid, false, true, true, false);
        m.set_procs(sample());
        assert!(m.set_open(10, false));
        assert!(!m.set_open(10, false), "already closed");
        assert!(m.set_open(10, true));
        assert!(!m.set_open(30, false), "no children");
    }
}
