//! Identifier newtypes. Ids are unique within a [`Session`](crate::Session) and never reused.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    /// Identifies a block (one tile: terminal, later editor, ...).
    BlockId
);
id_type!(
    /// Identifies a tab.
    TabId
);
id_type!(
    /// Identifies a window.
    WindowId
);
