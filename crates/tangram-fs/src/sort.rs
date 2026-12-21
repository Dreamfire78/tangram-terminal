//! Sorting helpers for directory listings (natural name order, folders first, ...).

use crate::types::Entry;
use std::cmp::Ordering;

/// Column a listing is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// By file name, in natural order (`file2` before `file10`).
    #[default]
    Name,
    /// By size in bytes.
    Size,
    /// By time of the last modification.
    Modified,
    /// By extension, then name.
    Kind,
}

/// How a listing is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOptions {
    /// Column to sort by.
    pub key: SortKey,
    /// Reverse the order of `key`.
    pub descending: bool,
    /// Directories (and links to directories) always before files, independent of direction.
    pub dirs_first: bool,
}

impl Default for SortOptions {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
            dirs_first: true,
        }
    }
}

/// Case-insensitive natural comparison: digit runs compare by numeric value (`a2` < `a10`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b), // equal ignoring case: deterministic tie-break
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let na = take_digits(&mut ai);
                let nb = take_digits(&mut bi);
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let la = ca.to_lowercase().next().unwrap_or(ca);
                let lb = cb.to_lowercase().next().unwrap_or(cb);
                if la != lb {
                    return la.cmp(&lb);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() {
            s.push(c);
            it.next();
        } else {
            break;
        }
    }
    s
}

/// Compare two entries according to `opts`.
pub fn compare_entries(a: &Entry, b: &Entry, opts: SortOptions) -> Ordering {
    if opts.dirs_first {
        let (da, db) = (a.is_dir_like(), b.is_dir_like());
        if da != db {
            return if da {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
    }
    let by_name = natural_cmp(&a.name, &b.name);
    let ord = match opts.key {
        SortKey::Name => by_name,
        SortKey::Size => a.size.cmp(&b.size).then(by_name),
        SortKey::Modified => a.modified.cmp(&b.modified).then(by_name),
        SortKey::Kind => natural_cmp(&a.extension(), &b.extension()).then(by_name),
    };
    if opts.descending { ord.reverse() } else { ord }
}

/// Sort in place (stable).
pub fn sort_entries(entries: &mut [Entry], opts: SortOptions) {
    entries.sort_by(|a, b| compare_entries(a, b, opts));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EntryKind;

    fn e(name: &str, dir: bool, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: name.into(),
            kind: if dir { EntryKind::Dir } else { EntryKind::File },
            size,
            modified: None,
            hidden: false,
            read_only: false,
            link_target: None,
            target_is_dir: dir,
            permissions: None,
        }
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("a2", "a10"), Ordering::Less);
        assert_eq!(natural_cmp("File1", "file2"), Ordering::Less);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert!(!natural_cmp("x01", "x1").is_eq());
    }

    #[test]
    fn dirs_first_even_when_descending() {
        let mut v = vec![e("b.txt", false, 1), e("z", true, 0), e("a", true, 0)];
        sort_entries(
            &mut v,
            SortOptions {
                descending: true,
                ..Default::default()
            },
        );
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["z", "a", "b.txt"]);
    }

    #[test]
    fn by_size_and_kind() {
        let mut v = vec![
            e("a.rs", false, 30),
            e("b.md", false, 10),
            e("c.rs", false, 20),
        ];
        sort_entries(
            &mut v,
            SortOptions {
                key: SortKey::Size,
                ..Default::default()
            },
        );
        assert_eq!(v[0].name, "b.md");
        sort_entries(
            &mut v,
            SortOptions {
                key: SortKey::Kind,
                ..Default::default()
            },
        );
        assert_eq!(v[0].name, "b.md");
        assert_eq!(v[2].name, "c.rs");
    }
}
