//! Writes to `connections.toml`: reloading the configuration, saving, importing and deleting
//! connections (the `impl TangramApp` part of the connections block).

use super::*;

impl TangramApp {
    /// Reads the configuration again after `connections.toml` was written (the file watcher
    /// would do it a moment later).
    pub(super) fn reload_connections(&mut self, ctx: &egui::Context) {
        match tangram_config::Config::load(&self.config.paths) {
            Ok(c) => {
                self.notices.retain(|n| n.source != NoticeSource::Config);
                self.apply_config(ctx, c);
            }
            Err(issue) => self.notify(NoticeSource::Config, true, issue.text()),
        }
    }

    /// Appends the checked sessions of the import preview to `connections.toml` (nothing else changes).
    pub(super) fn import_connections(
        &mut self,
        block: Option<ConnHost>,
        entries: &[tangram_config::mobaxterm::ImportEntry],
        ctx: &egui::Context,
    ) {
        match tangram_config::import_entries(&self.config.paths, entries) {
            Ok(n) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.import = None;
                    v.section = Section::Manage;
                    v.select_after_import(
                        &entries
                            .iter()
                            .map(|e| e.name().to_owned())
                            .collect::<Vec<_>>(),
                    );
                }
                self.reload_connections(ctx);
                self.set_conn_info(block, t::import::info_done(n), false);
            }
            Err(e) => {
                if let Some(p) = block
                    .and_then(|b| self.blocks.conn_mut(b))
                    .and_then(|v| v.import_panel())
                {
                    p.error = Some(t::import::err_not_saved(e.text()));
                }
            }
        }
    }

    pub(super) fn set_conn_info(&mut self, block: Option<ConnHost>, text: Text, error: bool) {
        if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
            v.info = Some((text, error));
        }
    }

    pub(super) fn save_connection(
        &mut self,
        block: Option<ConnHost>,
        entry: Box<OwnSsh>,
        original: Option<String>,
        remove: bool,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let name = entry.name.clone();
        let result = if remove {
            tangram_config::remove_ssh(&paths, &name).map(|_| ())
        } else {
            tangram_config::upsert_ssh(&paths, *entry)
        };
        // A renamed entry: the old name goes.
        let result = result.and_then(|()| match &original {
            Some(o) if !o.eq_ignore_ascii_case(&name) => {
                tangram_config::remove_ssh(&paths, o).map(|_| ())
            }
            _ => Ok(()),
        });
        match result {
            Ok(()) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.form = None;
                }
                if !remove && let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.select_after_save(&name);
                }
                let shown = Text::data(name.clone());
                let text = if remove {
                    t::conn::info_no_overrides(shown)
                } else {
                    t::conn::info_saved_ssh(shown)
                };
                self.set_conn_info(block, text, false);
                self.reload_connections(ctx);
            }
            Err(e) => {
                if let Some(f) = block
                    .and_then(|b| self.blocks.conn_mut(b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e.text()));
                }
            }
        }
    }

    /// Saves an own RDP entry: `connections.toml` first, then the remembered password and the one for
    /// the next connection attempt (both follow a rename), then the pin to forget. A problem after
    /// the file was written stays in the form, so nothing is lost silently.
    pub(super) fn save_rdp(
        &mut self,
        block: Option<ConnHost>,
        entry: tangram_config::OwnRdp,
        original: Option<String>,
        (password, one_shot): (
            &crate::rdpcred::PasswordChange,
            &crate::rdpcred::OneShotChange,
        ),
        forget_pin: Option<(String, u16)>,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        let name = entry.name.clone();
        let mut result = tangram_config::upsert_rdp(&paths, entry).map_err(|e| e.text());
        // A renamed entry: the old name goes.
        if result.is_ok()
            && let Some(o) = original
                .as_deref()
                .filter(|o| !o.eq_ignore_ascii_case(&name))
        {
            result = tangram_config::remove_rdp(&paths, o)
                .map(|_| ())
                .map_err(|e| e.text());
        }
        let mut late_problem = None;
        if result.is_ok() {
            // An edited entry (new password, secret, user) gets a fresh try.
            self.rdp.rejected.remove(&name);
            self.rdp
                .one_shot_passwords
                .apply(original.as_deref(), &name, one_shot);
            let store = self.remote.secrets.store();
            if let Err(e) = crate::rdpcred::apply_password_change(
                store.as_deref(),
                original.as_deref(),
                &name,
                password,
            ) {
                late_problem = Some(t::conn::err_saved_password_failed(e));
            }
            self.remote.secrets.invalidate();
            if let Some((host, port)) = forget_pin
                && let Err(e) =
                    tangram_rdp::KnownHosts::new(paths.rdp_known_hosts_file()).remove(&host, port)
            {
                // The error of the pin file is English text for logs: shown as data.
                late_problem
                    .get_or_insert(t::conn::err_saved_pin_failed(Text::data(e.to_string())));
            }
        }
        match (result, late_problem) {
            (Ok(()), None) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.form = None;
                }
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.select_after_save(&name);
                }
                self.set_conn_info(block, t::conn::info_saved(Text::data(name)), false);
                self.reload_connections(ctx);
            }
            (Ok(()), Some(problem)) => {
                if let Some(f) = block
                    .and_then(|b| self.blocks.conn_mut(b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(problem);
                }
                self.reload_connections(ctx);
            }
            (Err(e), _) => {
                if let Some(f) = block
                    .and_then(|b| self.blocks.conn_mut(b))
                    .and_then(|v| v.form.as_mut())
                {
                    f.error = Some(t::conn::err_not_saved(e));
                }
            }
        }
    }

    /// Deletes an own RDP entry and its remembered password.
    pub(super) fn delete_rdp(&mut self, block: Option<ConnHost>, name: &str, ctx: &egui::Context) {
        let paths = self.config.paths.clone();
        match tangram_config::remove_rdp(&paths, name) {
            Ok(true) => {
                self.rdp.one_shot_passwords.remove(name);
                let store = self.remote.secrets.store();
                // Without a secret store (non-Windows for now) there is nothing to clean up.
                let secret = match store.as_deref() {
                    Some(s) => crate::rdpcred::forget_password(Some(s), name),
                    None => Ok(()),
                };
                self.remote.secrets.invalidate();
                match secret {
                    Ok(()) => self.set_conn_info(
                        block,
                        t::conn::info_deleted_named(Text::data(name.to_owned())),
                        false,
                    ),
                    Err(e) => self.set_conn_info(
                        block,
                        t::conn::info_deleted_password_left(e, Text::data(name.to_owned())),
                        true,
                    ),
                }
                self.reload_connections(ctx);
            }
            Ok(false) => self.set_conn_info(
                block,
                t::conn::info_not_in_file(Text::data(name.to_owned())),
                true,
            ),
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }

    pub(super) fn remove_connection(
        &mut self,
        block: Option<ConnHost>,
        name: &str,
        done: Text,
        ctx: &egui::Context,
    ) {
        let paths = self.config.paths.clone();
        match tangram_config::remove_ssh(&paths, name) {
            Ok(true) => {
                self.set_conn_info(
                    block,
                    t::conn::info_named(done, Text::data(name.to_owned())),
                    false,
                );
                self.reload_connections(ctx);
            }
            Ok(false) => self.set_conn_info(
                block,
                t::conn::info_not_in_file(Text::data(name.to_owned())),
                true,
            ),
            Err(e) => self.set_conn_info(block, t::conn::err_not_saved(e.text()), true),
        }
    }
}
