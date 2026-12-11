//! Where a block does its work: this machine or one connection (an SSH host, a WSL
//! distribution, an RDP connection). Used to group blocks by connection (one tab per
//! connection, [`crate::Session::distribute_blocks`]) and wherever the app needs the SSH
//! connection of a block.

use crate::ids::{TabId, WindowId};
use crate::session::Session;
use crate::spec::{BlockSpec, Connection, Source};

/// The connection a block belongs to, from its spec alone.
///
/// The connections block, local terminals and views, markdown/image/file views on this machine
/// and blocks of unknown kinds are [`BlockPlace::Local`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BlockPlace {
    /// This machine.
    Local,
    /// A WSL distribution (its name as stored).
    Wsl(String),
    /// An SSH connection: the alias or typed `user@host[:port]` the block stores.
    Ssh(String),
    /// An RDP connection: the name of its `[[rdp]]` entry.
    Rdp(String),
}

impl BlockPlace {
    /// The connection's name as stored (`None` for this machine).
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Wsl(n) | Self::Ssh(n) | Self::Rdp(n) => Some(n),
        }
    }

    /// The SSH connection's name, if this is one.
    pub fn ssh(&self) -> Option<&str> {
        match self {
            Self::Ssh(n) => Some(n),
            _ => None,
        }
    }

    /// Whether two places are the same connection (WSL distribution names are compared without
    /// case, as Windows does).
    pub fn same_as(&self, other: &BlockPlace) -> bool {
        match (self, other) {
            (Self::Wsl(a), Self::Wsl(b)) => a.eq_ignore_ascii_case(b),
            (a, b) => a == b,
        }
    }

    /// A connection with an empty name is no connection: this machine.
    fn or_local(self) -> Self {
        match self.name() {
            Some(n) if n.trim().is_empty() => Self::Local,
            _ => self,
        }
    }
}

impl Source {
    /// The connection of a view block's source. A source this version cannot provide counts as
    /// the SSH connection it was stored with, if that can still be read, else as this machine.
    pub fn place(&self) -> BlockPlace {
        match self {
            Source::Local => BlockPlace::Local,
            Source::Remote { connection, .. } => BlockPlace::Ssh(connection.clone()),
            Source::Unavailable(kept) => kept
                .json()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
                .and_then(|v| {
                    v.get("connection")
                        .and_then(|c| c.as_str())
                        .map(str::to_owned)
                })
                .map_or(BlockPlace::Local, BlockPlace::Ssh),
        }
        .or_local()
    }
}

impl BlockSpec {
    /// The connection this block belongs to (see [`BlockPlace`]).
    pub fn place(&self) -> BlockPlace {
        match self {
            Self::Terminal { connection, .. } => match connection {
                Connection::Local => BlockPlace::Local,
                Connection::Wsl { distro } => BlockPlace::Wsl(distro.clone()),
                Connection::Ssh { name } => BlockPlace::Ssh(name.clone()),
            },
            Self::Rdp { connection } => BlockPlace::Rdp(connection.clone()),
            Self::Stream { connection, .. } => connection
                .as_ref()
                .map_or(BlockPlace::Local, |c| BlockPlace::Ssh(c.clone())),
            Self::Connections { .. } | Self::Unknown => BlockPlace::Local,
            other => other.source().map_or(BlockPlace::Local, Source::place),
        }
        .or_local()
    }
}

impl Session {
    /// The block tabs of normal window `window` (settings tabs never) that show at least one block
    /// of connection `place` in their layout, in tab order. Blocks detached from a tab do not count.
    /// An unknown or detached window has none.
    pub fn tabs_with_place(&self, window: WindowId, place: &BlockPlace) -> Vec<TabId> {
        let Some(w) = self.window(window).filter(|w| !w.is_detached()) else {
            return Vec::new();
        };
        w.tabs
            .iter()
            .filter(|t| t.holds_blocks())
            .filter(|t| {
                t.blocks()
                    .into_iter()
                    .any(|b| self.spec(b).is_some_and(|s| s.place().same_as(place)))
            })
            .map(|t| t.id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{OpenFile, RunAs, Via};

    pub(crate) fn term(connection: Connection) -> BlockSpec {
        let mut s = BlockSpec::terminal("pwsh");
        if let BlockSpec::Terminal { connection: c, .. } = &mut s {
            *c = connection;
        }
        s
    }

    #[test]
    fn terminals_belong_to_their_connection() {
        assert_eq!(term(Connection::Local).place(), BlockPlace::Local);
        assert_eq!(
            term(Connection::Wsl {
                distro: "Ubuntu".into()
            })
            .place(),
            BlockPlace::Wsl("Ubuntu".into())
        );
        assert_eq!(
            term(Connection::Ssh { name: "web".into() }).place(),
            BlockPlace::Ssh("web".into())
        );
        // An empty name is no connection.
        assert_eq!(
            term(Connection::Ssh { name: " ".into() }).place(),
            BlockPlace::Local
        );
    }

    #[test]
    fn views_follow_their_source() {
        let dir = BlockSpec::directory("/");
        assert_eq!(dir.place(), BlockPlace::Local);
        let remote = dir.clone().with_source(Source::remote("web"));
        assert_eq!(remote.place(), BlockPlace::Ssh("web".into()));
        let root = dir.with_source(Source::Remote {
            connection: "web".into(),
            run_as: Some(RunAs::new("root", Via::Sudo)),
        });
        assert_eq!(root.place(), BlockPlace::Ssh("web".into()));
        let file = BlockSpec::file(OpenFile::new("/etc/hosts"));
        assert_eq!(file.place(), BlockPlace::Local);
        assert_eq!(BlockSpec::connections().place(), BlockPlace::Local);
        assert_eq!(BlockSpec::Unknown.place(), BlockPlace::Local);
    }

    #[test]
    fn rdp_and_streams() {
        let rdp = BlockSpec::Rdp {
            connection: "pc".into(),
        };
        assert_eq!(rdp.place(), BlockPlace::Rdp("pc".into()));
        assert_eq!(
            BlockSpec::stream(String::new(), false, Some("web".into()), 0).place(),
            BlockPlace::Ssh("web".into())
        );
        assert_eq!(
            BlockSpec::stream(String::new(), false, None, 0).place(),
            BlockPlace::Local
        );
    }

    #[test]
    fn an_unavailable_source_keeps_its_connection_if_known() {
        let s: Source =
            serde_json::from_str(r#"{"kind":"remote","connection":"web","run_as":{"user":"x"}}"#)
                .unwrap();
        assert!(matches!(s, Source::Unavailable(_)));
        assert_eq!(s.place(), BlockPlace::Ssh("web".into()));
        let s: Source = serde_json::from_str(r#"{"kind":"satellite","dish":"a"}"#).unwrap();
        assert!(matches!(s, Source::Unavailable(_)));
        assert_eq!(s.place(), BlockPlace::Local);
        assert_eq!(Source::unavailable().place(), BlockPlace::Local);
    }

    #[test]
    fn tabs_with_a_connection_are_found_per_window() {
        use crate::Direction;
        let web = || term(Connection::Ssh { name: "web".into() });
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::terminal("pwsh"));
        let (t2, b2) = s.add_tab(w.window, None, web(), false).unwrap();
        let (t3, _) = s
            .add_tab(w.window, None, BlockSpec::directory("/"), false)
            .unwrap();
        s.split_block(b2, Direction::Right, BlockSpec::directory("/x"))
            .unwrap();
        let other = s.new_window(None, web());
        let web_place = BlockPlace::Ssh("web".into());
        assert_eq!(s.tabs_with_place(w.window, &web_place), vec![t2]);
        assert_eq!(
            s.tabs_with_place(w.window, &BlockPlace::Local),
            vec![w.tab, t2, t3]
        );
        assert_eq!(s.tabs_with_place(other.window, &web_place), vec![other.tab]);
        // A remote directory view of the same connection makes the tab count too.
        let remote = BlockSpec::directory("/").with_source(Source::remote("web"));
        let b3 = s.split_block(w.block, Direction::Right, remote).unwrap();
        assert_eq!(s.tabs_with_place(w.window, &web_place), vec![w.tab, t2]);
        // Detached blocks are in another window: they do not count for the tab.
        s.detach_block(b3).unwrap();
        assert_eq!(s.tabs_with_place(w.window, &web_place), vec![t2]);
        // Settings tabs, unknown windows and detached windows have none.
        let (st, _) = s.open_settings_tab(w.window, "S").unwrap();
        assert!(
            !s.tabs_with_place(w.window, &BlockPlace::Local)
                .contains(&st)
        );
        assert!(s.tabs_with_place(WindowId(999), &web_place).is_empty());
    }

    #[test]
    fn wsl_names_compare_without_case() {
        let a = BlockPlace::Wsl("Ubuntu".into());
        assert!(a.same_as(&BlockPlace::Wsl("ubuntu".into())));
        assert!(!a.same_as(&BlockPlace::Ssh("Ubuntu".into())));
        assert!(!BlockPlace::Ssh("Web".into()).same_as(&BlockPlace::Ssh("web".into())));
    }
}
