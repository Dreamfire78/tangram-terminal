//! The connections block, UI-independent part. Drawing and the commands' effects are in `connui.rs`.
//!
//! - `rows`: what an action works on, the lines of "Offen" and "Verwalten", the source chips.
//! - `fields`, `form`: the edit form of an own SSH connection with its keyboard handling and validation
//!   (`rdp_form`, `team_form`, `team_file`, `multi` are the variants for RDP, linked files and several connections).
//! - `confirm`: the questions (delete, end sessions, discard).
//! - `cmd`: sections, focus, buttons, the data of one frame and the commands for the app.
//! - `state`, `activate`, `actions`, `keys`: `ConnView`, the state of one block, with its buttons, actions and the
//!   keyboard state machine.

use tangram_config::{ConnectionEntry, ConnectionSource, Connections, OwnSsh};
use tangram_i18n::{Text, t};

mod actions;
mod activate;
mod btnrow;
mod cmd;
mod confirm;
mod fields;
mod form;
mod guard;
mod import;
mod keys;
mod multi;
mod rdp_form;
mod rows;
mod state;
mod tags;
pub(crate) mod team_file;
pub(crate) mod team_form;
#[cfg(test)]
mod test_support;

pub(crate) use multi::{DeleteMany, MultiForm, SelKey, names_quoted, names_text};

pub(crate) use import::{
    ChoiceAct, ImportAct, ImportChoice, ImportPanel, ImportSource, ImportState, LoadOutcome,
    start as start_import, start_probe,
};

pub(crate) use cmd::*;
pub(crate) use confirm::*;
pub(crate) use fields::*;
pub(crate) use form::*;
pub(crate) use rows::*;
pub(crate) use state::*;
pub(crate) use tags::{MRow, OPEN_ALL_ASK_ABOVE, fold_key};
