//! "Run as another user" for remote view blocks: what the block menu, the chip
//! and the password dialog call. The block's [`Source`] carries the user
//! (`run_as`, stored with the session); the hub (`tangram_remote::Helpers`) runs one helper per
//! (connection, user) and holds its rules (no automatic repeats, one attempt
//! at a time, remembered passwords only after success).
//!
//! - State per block: [`TangramApp::block_run_as_state`] (`None`: not a remote view block, or the
//!   login user). The views already show it as a placeholder (`LinkState::NeedsUser`, ...).
//! - Password: [`TangramApp::submit_run_as_password`] (with "remember"); [`TangramApp::cancel_run_as`],
//!   [`TangramApp::retry_run_as`], [`TangramApp::forget_run_as_password`].
//! - Switching the user, also "su instead" after sudo refused: [`TangramApp::set_block_run_as`] /
//!   [`TangramApp::switch_block_to_su`] give the block a new source and make its views again (all
//!   blocks of the old source keep theirs). An open password counts for every block of the same
//!   source as long as its helper runs; new blocks opened from such a block inherit the user
//!   (`source_from`).
//!   The user interface on top of this is `crate::run_as_ui`.

use std::sync::Arc;

use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, RunAs, Source, Via};
use tangram_remote::{HelperKey, RunAsState, SubmitError};
use tangram_ssh::Secret;

use crate::app::TangramApp;
use crate::run_as_term::TermAs;

/// A step of the user's side that a button of a block offers (run by
/// `TangramApp::run_as_act` in `run_as_ui.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunAsAct {
    /// Opens the password question (the user pressed the button; nothing opens by itself).
    EnterPassword,
    /// Stops the running attempt.
    Cancel,
    /// "Erneut versuchen" after sudo refused.
    Retry,
    /// Deletes the remembered password (it was refused).
    Forget,
    /// "Mit su versuchen" after sudo refused.
    TrySu,
}

impl RunAsAct {
    pub fn label(self) -> Text {
        match self {
            RunAsAct::EnterPassword => t::run_as_ui::act_enter_password(),
            RunAsAct::Cancel => t::run_as_ui::act_cancel(),
            RunAsAct::Retry => t::run_as_ui::act_retry(),
            RunAsAct::Forget => t::run_as_ui::act_forget(),
            RunAsAct::TrySu => t::run_as_ui::act_try_su(),
        }
    }

    /// What the button does, in words.
    pub fn hint(self) -> Text {
        match self {
            RunAsAct::EnterPassword => t::run_as_ui::act_enter_password_hint(),
            RunAsAct::Cancel => t::run_as_ui::act_cancel_hint(),
            RunAsAct::Retry => t::run_as_ui::act_retry_hint(),
            RunAsAct::Forget => t::run_as_ui::act_forget_hint(),
            RunAsAct::TrySu => t::run_as_ui::act_try_su_hint(),
        }
    }
}

impl TangramApp {
    /// The hub key of block `id`'s helper when it runs as another user; for an SSH terminal as another user
    /// the key of its switch.
    pub(crate) fn block_helper_key(&self, id: BlockId) -> Option<HelperKey> {
        if let Some(t) = self.term_run_as(id) {
            return Some(t.key.clone());
        }
        let key = self.views.get(&id)?.remote()?.link()?.helper_key()?;
        key.run_as.is_some().then_some(key)
    }

    /// The switch of SSH terminal `id` when it runs as another user.
    pub(crate) fn term_run_as(&self, id: BlockId) -> Option<Arc<TermAs>> {
        self.blocks.get(&id)?.run_as()
    }

    /// Where block `id`'s start as another user stands (`None`: not such a block). Never blocks.
    pub(crate) fn block_run_as_state(&self, id: BlockId) -> Option<RunAsState> {
        if let Some(t) = self.term_run_as(id) {
            return Some(t.state());
        }
        let key = self.block_helper_key(id)?;
        let helpers = self.remote.helpers_if_running()?;
        Some(helpers.run_as_state(&key))
    }

    /// The password the user typed for block `id` (sudo: the login user's, su: the target's),
    /// with "remember". Returns at once; the attempt runs in the background.
    pub(crate) fn submit_run_as_password(
        &mut self,
        id: BlockId,
        password: Secret,
        remember: bool,
    ) -> Result<(), SubmitError> {
        if let Some(t) = self.term_run_as(id) {
            // The terminal sends it on sudo's prompt (or hands it to the daemon for su's).
            self.remote.secrets.invalidate();
            return t.submit(password, remember);
        }
        let key = self.block_helper_key(id).ok_or(SubmitError::NotRunAs)?;
        let helpers = self
            .remote
            .helpers_if_running()
            .ok_or(SubmitError::NotRunAs)?;
        let r = helpers.submit_password(&key, password, remember);
        // The settings page lists remembered entries.
        self.remote.secrets.invalidate();
        r
    }

    /// The user closed the password question / stops a running attempt.
    pub(crate) fn cancel_run_as(&self, id: BlockId) {
        if let Some(t) = self.term_run_as(id) {
            t.cancel();
            return;
        }
        if let (Some(key), Some(h)) = (self.block_helper_key(id), self.remote.helpers_if_running())
        {
            h.cancel(&key);
        }
    }

    /// "Erneut versuchen" for block `id` (a user action).
    pub(crate) fn retry_run_as(&self, id: BlockId) {
        if let Some(t) = self.term_run_as(id) {
            t.retry();
            return;
        }
        if let (Some(key), Some(h)) = (self.block_helper_key(id), self.remote.helpers_if_running())
        {
            h.retry_run_as(&key);
        }
    }

    /// Deletes the remembered password of block `id`'s user (sudo: the login user's on that host).
    pub(crate) fn forget_run_as_password(&mut self, id: BlockId) -> Result<(), Text> {
        let key = self
            .block_helper_key(id)
            .ok_or_else(t::run_as_ui::fail_not_run_as)?;
        let helpers = self
            .remote
            .helpers_if_running()
            .ok_or_else(t::run_as_ui::fail_not_connected)?;
        let r = helpers
            .forget_password(&key)
            .map_err(|e| crate::remote_text::forget_error(&e));
        self.remote.secrets.invalidate();
        if r.is_ok()
            && let Some(t) = self.term_run_as(id)
        {
            t.forgotten();
        }
        r
    }

    /// Block `id` works as `run_as` from now on (`None`: the login user): a new source, its views
    /// are made again (on the same path). Only remote view blocks; refused while a view has
    /// unsaved changes. Terminals as another user are handled elsewhere. `Err`: the reason, as text.
    pub(crate) fn set_block_run_as(
        &mut self,
        id: BlockId,
        run_as: Option<RunAs>,
    ) -> Result<(), Text> {
        let current = self
            .views
            .get(&id)
            .and_then(|st| st.spec())
            .or_else(|| self.session.spec(id).cloned())
            .ok_or_else(t::run_as_ui::fail_gone)?;
        let next = with_run_as(&current, run_as)?;
        if next == current {
            return Ok(());
        }
        let unsaved = self
            .views
            .get(&id)
            .is_some_and(|st| st.views().any(|v| v.unsaved().is_some()));
        if unsaved {
            return Err(t::run_as_ui::fail_unsaved());
        }
        self.drop_view(id);
        if let Some(s) = self.session.spec_mut(id) {
            *s = next;
        }
        self.create_view(id);
        Ok(())
    }

    /// "Mit su versuchen" after sudo refused: the same user over su; it asks for the target's
    /// password (the sudo password is never handed on).
    pub(crate) fn switch_block_to_su(&mut self, id: BlockId) -> Result<(), Text> {
        // An SSH terminal: the same block starts again over su (a new shell; the old one never ran as
        // the target).
        if let Some(BlockSpec::Terminal {
            run_as: Some(r),
            durable,
            ..
        }) = self.session.spec_mut(id)
        {
            r.via = Via::Su;
            *durable = None;
            self.win
                .durable_pending
                .push(crate::durable_ui::DurableAction::Restart(id));
            return Ok(());
        }
        let user = self
            .session
            .spec(id)
            .and_then(BlockSpec::source)
            .and_then(Source::run_as)
            .map(|r| r.user.clone())
            .ok_or_else(t::run_as_ui::fail_not_run_as)?;
        self.set_block_run_as(id, Some(RunAs::new(user, Via::Su)))
    }

    /// "Benutzer wechseln …" in SSH terminal `id`: a new terminal block next to it as `run_as` (`None`:
    /// the login user); the running shell stays as it is. Opened at the end of the frame.
    pub(crate) fn open_terminal_as(
        &mut self,
        id: BlockId,
        run_as: Option<RunAs>,
    ) -> Result<(), Text> {
        let spec = match self.session.spec(id) {
            Some(BlockSpec::Terminal {
                profile,
                connection: connection @ tangram_layout::Connection::Ssh { .. },
                ..
            }) => BlockSpec::Terminal {
                profile: profile.clone(),
                connection: connection.clone(),
                cwd: None,
                zoom_percent: tangram_layout::DEFAULT_ZOOM_PERCENT,
                run: None,
                durable: None,
                // Durable as for every new terminal: the connection's setting (ask/always/never), not this
                // block's own choice.
                durable_mode: None,
                run_as,
                admin: false,
            },
            _ => return Err(t::run_as_ui::fail_only_ssh_terminals()),
        };
        self.win
            .durable_pending
            .push(crate::durable_ui::DurableAction::OpenBeside { from: id, spec });
        Ok(())
    }
}

/// `spec` working as `run_as`: only for remote view blocks (also the view below a file).
fn with_run_as(spec: &BlockSpec, run_as: Option<RunAs>) -> Result<BlockSpec, Text> {
    if matches!(spec, BlockSpec::Terminal { .. }) {
        return Err(t::run_as_ui::fail_terminals_later());
    }
    match spec.source() {
        Some(src @ Source::Remote { .. }) => {
            Ok(spec.clone().with_source(src.clone().with_run_as(run_as)))
        }
        _ => Err(t::run_as_ui::fail_only_remote()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::host::source_from;
    use tangram_layout::{Connection, DEFAULT_ZOOM_PERCENT, OpenFile};

    fn root() -> RunAs {
        RunAs::new("root", Via::Sudo)
    }

    fn ssh_terminal(run_as: Option<RunAs>) -> BlockSpec {
        BlockSpec::Terminal {
            profile: String::new(),
            connection: Connection::Ssh { name: "web".into() },
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            run_as,
            admin: false,
        }
    }

    #[test]
    fn new_blocks_inherit_the_user() {
        let web_root = Source::remote("web").with_run_as(Some(root()));
        // From a remote view block (directory, processes, a file over its directory).
        for spec in [
            BlockSpec::directory("/etc").with_source(web_root.clone()),
            BlockSpec::processes().with_source(web_root.clone()),
            BlockSpec::system().with_source(web_root.clone()),
        ] {
            assert_eq!(source_from(Some(&spec)), web_root, "{spec:?}");
        }
        // From an SSH terminal as another user (stored only; its own behaviour is separate).
        assert_eq!(source_from(Some(&ssh_terminal(Some(root())))), web_root);
        assert_eq!(
            source_from(Some(&ssh_terminal(None))),
            Source::remote("web")
        );
        // A view of this machine stays this machine.
        assert_eq!(
            source_from(Some(&BlockSpec::directory("C:\\"))),
            Source::Local
        );
        assert_eq!(source_from(None), Source::Local);
    }

    #[test]
    fn switching_changes_the_whole_block_and_only_remote_views() {
        let dir = BlockSpec::directory("/etc").with_source(Source::remote("web"));
        let file = BlockSpec::File {
            file: OpenFile::new("/etc/hosts"),
            below: Some(Box::new(dir.clone())),
            source: Source::remote("web"),
            tabs: Vec::new(),
            active: 0,
        };
        let su = RunAs::new("root", Via::Su);
        let s = with_run_as(&file, Some(su.clone())).unwrap();
        assert_eq!(s.source().and_then(Source::run_as), Some(&su));
        let BlockSpec::File { below: Some(b), .. } = &s else {
            panic!("{s:?}");
        };
        assert_eq!(
            b.source().and_then(Source::run_as),
            Some(&su),
            "the directory below too"
        );
        assert_eq!(
            with_run_as(&s, None).unwrap(),
            file,
            "back to the login user"
        );
        assert!(with_run_as(&BlockSpec::directory("/"), Some(su.clone())).is_err());
        assert!(with_run_as(&ssh_terminal(None), Some(su)).is_err());
    }
}
