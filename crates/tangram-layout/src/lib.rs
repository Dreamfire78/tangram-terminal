//! Window / tab / tiling-layout data model of Tangram.
//!
//! No UI, no I/O: the app draws what [`Tab::compute`] returns and calls the operations on
//! [`Session`], [`Window`], [`Tab`] and [`Layout`]; persistence just (de)serialises
//! [`Session`] with serde (any format).
//!
//! ```
//! use tangram_layout::{BlockSpec, Direction, Rect, Session};
//!
//! let mut s = Session::new();
//! let w = s.new_window(None, BlockSpec::terminal("pwsh"));
//! let right = s.split_block(w.block, Direction::Right, BlockSpec::terminal("cmd")).unwrap();
//!
//! let area = Rect::new(0.0, 0.0, 1000.0, 600.0);
//! let tab = s.tab(w.tab).unwrap();
//! let (blocks, dividers) = tab.compute(area, 4.0);
//! assert_eq!(blocks.len(), 2);
//! assert_eq!(dividers.len(), 1);
//! assert_eq!(tab.focused, Some(right));
//!
//! let closed = s.close_block(right).unwrap();
//! assert_eq!(closed.blocks, vec![right]); // the app stops that terminal now
//! ```

#![warn(missing_docs)]

mod arrange;
mod detach;
mod fragment;
mod geom;
mod ids;
mod layout;
mod place;
mod regroup;
mod session;
mod spec;
mod tab;
mod window;

pub use arrange::{
    BlockClass, STRIP_DEFAULT_SHARE, STRIP_MAX_SHARE, STRIP_MIN_HEIGHT, STRIP_MIN_WIDTH, arrange,
};
pub use fragment::Imported;
pub use geom::{Point, Rect, Size};
pub use ids::{BlockId, TabId, WindowId};
pub use layout::{
    Axis, DOCK_EDGE_DEFAULT_PERCENT, DOCK_EDGE_MAX_PERCENT, DOCK_EDGE_MIN_PERCENT, Direction,
    Divider, DropZone, Layout, LayoutError, LayoutRepairs, MIN_RATIO, Node,
    clamp_dock_edge_percent, drop_zone_at, edge_dock_rect, edge_dock_share, swap_rect,
};
pub use place::BlockPlace;
pub use regroup::Regrouped;
pub use session::{Closed, NewWindow, Problem, SESSION_VERSION, Session, SessionError};
pub use spec::{
    BlockSpec, Connection, DEFAULT_ZOOM_PERCENT, DeviceChoice, DirSort, DiskSort, DurableRef,
    FileView, LogFilter, LogPattern, OpenFile, Preserved, ProcSort, RunAs, RunSpec, Source,
    StreamTab, SysCurve, Via,
};
pub use tab::{Tab, TabKind};
pub use window::{Detached, Window, WindowBounds, WindowError};
