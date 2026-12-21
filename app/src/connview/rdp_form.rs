//! The form for an own RDP connection: the same `EditForm` mechanism as for SSH (fields,
//! keyboard, drop-downs), with its own field list, validation and result.

use tangram_config::{OwnRdp, RdpKeyboardLayout};
use zeroize::Zeroizing;

use super::*;
use crate::rdpcred::{OneShotChange, PasswordChange, RdpSecret};

/// What the form knows about an RDP entry beyond its fields.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RdpMeta {
    /// The entry before editing: keys without a form field stay.
    pub base: OwnRdp,
    /// A password is remembered for the entry (`rdp-password:<name>`).
    pub remembered: bool,
    /// Host and port of the pinned server certificate (`rdp_known_hosts.toml`), if there is one.
    pub pin: Option<(String, u16)>,
}

/// The result of a valid RDP form.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RdpSave {
    pub entry: OwnRdp,
    pub password: PasswordChange,
    /// The password for the next connection attempt only (memory only).
    pub one_shot: OneShotChange,
    /// Delete this pin (host, port) after saving.
    pub forget_pin: Option<(String, u16)>,
}

/// The field value of the keyboard choice "like the server".
const KEYBOARD_SERVER: &str = "server";

fn keyboard_text(v: Option<&str>) -> String {
    match v.map(str::trim) {
        None | Some("") => String::new(),
        Some(t) if t.eq_ignore_ascii_case("auto") => String::new(),
        Some(t) if t.eq_ignore_ascii_case("server") => KEYBOARD_SERVER.to_owned(),
        Some(t) => t.to_owned(),
    }
}

fn field(id: FieldId, label: Text, value: String, placeholder: Text) -> FormField {
    FormField {
        id,
        label,
        value,
        placeholder,
        error: None,
        choices: None,
        switch: None,
    }
}

/// A switch. `default`: what applies while the key is empty; `value` is `""` (untouched),
/// `"1"` or `"0"`; `text` is shown beside the switch.
fn switch(id: FieldId, label: Text, value: String, default: bool, text: Text) -> FormField {
    FormField {
        switch: Some(default),
        ..field(id, label, value, text)
    }
}

fn choice(
    id: FieldId,
    label: Text,
    value: String,
    placeholder: Text,
    choices: Vec<FieldChoice>,
) -> FormField {
    FormField {
        choices: Some(choices),
        ..field(id, label, value, placeholder)
    }
}

impl EditForm {
    /// A new, empty own RDP connection.
    pub fn new_rdp() -> Self {
        Self::rdp_form(
            t::conn::title_new_rdp(),
            None,
            OwnRdp::default(),
            false,
            None,
        )
    }

    /// Edits the own RDP entry `entry` (`remembered`: a password is stored for it; `pin`: host and port
    /// of its pinned certificate).
    pub fn edit_rdp(
        entry: &ConnectionEntry,
        connections: &Connections,
        remembered: bool,
        pin: Option<(String, u16)>,
    ) -> Self {
        let base = connections
            .own
            .rdp
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(&entry.id))
            .cloned()
            .unwrap_or_else(|| OwnRdp {
                name: entry.id.clone(),
                ..OwnRdp::default()
            });
        Self::rdp_form(
            t::conn::title_edit(Text::data(entry.name.clone())),
            Some(entry.id.clone()),
            base,
            remembered,
            pin,
        )
    }

    /// A new RDP connection with the values of the entry `entry` ("Duplizieren"); the remembered password and the
    /// pinned certificate stay with the original.
    pub fn duplicate_rdp(
        entry: &ConnectionEntry,
        connections: &Connections,
        taken: &[String],
    ) -> Self {
        let mut form = Self::edit_rdp(entry, connections, false, None);
        let name = super::copy_name(&entry.id, taken);
        form.title = t::conn::title_duplicate(Text::data(entry.name.clone()));
        form.original = None;
        if let Some(meta) = form.rdp.as_mut() {
            meta.base.name = name.clone();
        }
        if let Some(f) = form.fields.iter_mut().find(|f| f.id == FieldId::Name) {
            f.value = name;
        }
        form.cursor = 0;
        form
    }

    /// Marks that a password typed without "merken" waits for the next connection attempt of the entry
    /// (the password field then says so, unless a remembered one exists).
    pub fn with_one_shot_password(mut self, pending: bool) -> Self {
        let Some(meta) = self.rdp.as_ref() else {
            return self;
        };
        if pending
            && !meta.remembered
            && let Some(f) = self.fields.iter_mut().find(|f| f.id == FieldId::Password)
        {
            f.placeholder = t::conn::ph_password_once();
        }
        self
    }

    pub(super) fn rdp_form(
        title: Text,
        original: Option<String>,
        base: OwnRdp,
        remembered: bool,
        pin: Option<(String, u16)>,
    ) -> Self {
        let v = |o: &Option<String>| o.clone().unwrap_or_default();
        let mut locales = vec![
            FieldChoice::none(),
            FieldChoice::keyed(KEYBOARD_SERVER, t::conn::keyboard_server()),
        ];
        locales.extend(
            tangram_config::rdp_keyboard_locales().map(|l| FieldChoice::named(l.to_owned())),
        );
        let keyboard = keyboard_text(base.keyboard_layout.as_deref());
        // A value that is none of the choices (a hexadecimal id) stays selectable, as it is.
        if !locales.iter().any(|c| c.value == keyboard) {
            locales.push(FieldChoice::named(keyboard.clone()));
        }
        let mut fields = vec![
            field(
                FieldId::Name,
                t::conn::label_name(),
                base.name.clone(),
                t::conn::ph_name_rdp(),
            ),
            field(
                FieldId::Host,
                t::conn::label_host(),
                v(&base.host),
                t::conn::ph_host_rdp(),
            ),
            field(
                FieldId::Port,
                t::conn::label_port(),
                base.port.map(|p| p.to_string()).unwrap_or_default(),
                Text::data("3389"),
            ),
            field(
                FieldId::User,
                t::conn::label_user(),
                v(&base.user),
                t::conn::ph_user_rdp(),
            ),
            field(
                FieldId::Domain,
                t::conn::label_domain(),
                v(&base.domain),
                t::conn::ph_domain(),
            ),
            field(
                FieldId::Password,
                t::conn::label_password(),
                String::new(),
                if remembered {
                    t::conn::ph_password_kept()
                } else {
                    t::conn::ph_password_ask()
                },
            ),
            switch(
                FieldId::Remember,
                t::conn::label_remember(),
                switch_text(Some(remembered)),
                false,
                t::conn::switch_remember(),
            ),
            choice(
                FieldId::PasswordSecret,
                t::conn::label_password_secret(),
                v(&base.password_secret),
                no_secret(),
                vec![FieldChoice::none()],
            ),
            choice(
                FieldId::Keyboard,
                t::conn::label_keyboard(),
                keyboard,
                t::conn::ph_keyboard_auto(),
                locales,
            ),
            switch(
                FieldId::Clipboard,
                t::conn::label_clipboard(),
                switch_text(base.clipboard),
                true,
                t::conn::switch_clipboard(),
            ),
            switch(
                FieldId::NavKeys,
                t::conn::label_nav_keys(),
                switch_text(base.send_navigation_keys),
                false,
                t::conn::switch_nav_keys(),
            ),
            switch(
                FieldId::LegacySecurity,
                t::conn::label_legacy_security(),
                switch_text(base.legacy_security),
                false,
                t::conn::switch_legacy_security(),
            ),
            switch(
                FieldId::SendUserName,
                t::conn::label_send_user_name(),
                switch_text(base.send_user_name),
                false,
                t::conn::switch_send_user_name(),
            ),
        ];
        fields.insert(1, super::tags_field(tangram_config::tags_text(&base.tags)));
        fields.push(super::open_in_tab_field(base.open_in_tab));
        if pin.is_some() {
            fields.push(switch(
                FieldId::Fingerprint,
                t::conn::label_certificate(),
                SWITCH_OFF.to_owned(),
                false,
                t::conn::switch_forget_certificate(),
            ));
        }
        let new = original.is_none();
        Self {
            title,
            source: (!new).then_some(ConnectionSource::Own),
            original,
            base: OwnSsh::default(),
            fields,
            cursor: 0,
            error: None,
            scroll_y: 0.0,
            scrolled_to: None,
            wsl: None,
            known_tags: Vec::new(),
            grouped: false,
            advanced_open: false,
            key_pick: None,
            multi: None,
            team: None,
            file: None,
            pair: None,
            baseline: None,
            rdp: Some(RdpMeta {
                base,
                remembered,
                pin,
            }),
        }
        .arrange()
    }

    /// Checks the RDP fields; on success what to write. Errors go into the fields (the keyboard
    /// moves to the first one).
    pub fn validate_rdp(&mut self, cx: &ValidateCtx) -> Option<RdpSave> {
        let meta = self.rdp.clone()?;
        for f in &mut self.fields {
            f.error = None;
        }
        self.error = None;
        let mut errors: Vec<(FieldId, Text)> = Vec::new();
        let (name, derived) = match &self.team {
            // The overrides of a connection of a linked file are saved under its id.
            Some(m) => (m.id.clone(), false),
            None => self.effective_name(),
        };
        // An empty name with an empty host: the missing host is reported below.
        if self.team.is_some() || name.is_empty() {
        } else if (!derived && name.chars().any(|c| c.is_whitespace() || c.is_control()))
            || name.contains(NAME_FORBIDDEN)
        {
            errors.push((
                FieldId::Name,
                if derived {
                    t::conn::err_name_host_chars()
                } else {
                    t::conn::err_name_chars()
                },
            ));
        } else {
            let renamed = self
                .original
                .as_ref()
                .is_none_or(|o| !o.eq_ignore_ascii_case(&name));
            if renamed
                && cx
                    .own_names
                    .iter()
                    .chain(&cx.rdp_names)
                    .any(|n| n.eq_ignore_ascii_case(&name))
            {
                errors.push((
                    FieldId::Name,
                    if derived {
                        t::conn::err_name_taken_host(Text::data(name.clone()))
                    } else {
                        t::conn::err_name_taken()
                    },
                ));
            }
        }
        let host = self.value(FieldId::Host).to_owned();
        // An override without a host keeps the host of the file.
        if host.is_empty() && self.team.is_none() {
            errors.push((FieldId::Host, t::conn::err_host_missing()));
        } else if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            errors.push((FieldId::Host, t::conn::err_host_spaces()));
        }
        let port_text = self.value(FieldId::Port).to_owned();
        let mut port = None;
        if !port_text.is_empty() {
            match port_text.parse::<u16>() {
                Ok(p) if p >= 1 => port = Some(p),
                _ => errors.push((FieldId::Port, t::conn::err_port())),
            }
        }
        let user = self.value(FieldId::User).to_owned();
        if user.chars().any(char::is_control) {
            errors.push((FieldId::User, t::conn::err_user_control()));
        }
        let domain = self.value(FieldId::Domain).to_owned();
        if domain.chars().any(|c| c.is_control() || c == '\\') {
            errors.push((FieldId::Domain, t::conn::err_domain()));
        }
        // The password: typed text is kept untrimmed.
        let typed = self
            .fields
            .iter()
            .find(|f| f.id == FieldId::Password)
            .map(|f| Zeroizing::new(f.value.clone()))
            .unwrap_or_default();
        let remember = self.value(FieldId::Remember) == SWITCH_ON;
        let keyboard = match self.value(FieldId::Keyboard) {
            "" => None,
            KEYBOARD_SERVER => Some("server".to_owned()),
            other => {
                if let Err(e) = RdpKeyboardLayout::parse(other) {
                    errors.push((FieldId::Keyboard, e));
                }
                Some(other.to_owned())
            }
        };
        for (id, e) in &errors {
            if let Some(f) = self.fields.iter_mut().find(|f| f.id == *id) {
                f.error = Some(e.clone());
            }
        }
        self.open_advanced_for_errors();
        if let Some((id, _)) = errors.first() {
            if let Some(i) = self.fields.iter().position(|f| f.id == *id) {
                self.cursor = i;
            }
            return None;
        }
        let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        // A typed password is remembered with "merken", otherwise it is for the next connection attempt only
        // (memory only). Switching "merken" off forgets a remembered one either way.
        let (password, one_shot) = match (remember, typed.is_empty()) {
            (true, true) => (PasswordChange::Keep, OneShotChange::Keep),
            (true, false) => (PasswordChange::Set(RdpSecret(typed)), OneShotChange::Clear),
            (false, empty) => (
                if meta.remembered {
                    PasswordChange::Forget
                } else {
                    PasswordChange::Keep
                },
                if empty {
                    OneShotChange::Keep
                } else {
                    OneShotChange::Set(RdpSecret(typed))
                },
            ),
        };
        let forget_pin = (self.value(FieldId::Fingerprint) == SWITCH_ON)
            .then(|| meta.pin.clone())
            .flatten();
        Some(RdpSave {
            entry: OwnRdp {
                name,
                host: opt(&host),
                port,
                user: opt(&user),
                domain: opt(&domain),
                password_secret: opt(self.value(FieldId::PasswordSecret)),
                keyboard_layout: keyboard,
                clipboard: switch_of(self.value(FieldId::Clipboard)),
                send_navigation_keys: switch_of(self.value(FieldId::NavKeys)),
                legacy_security: switch_of(self.value(FieldId::LegacySecurity)),
                send_user_name: switch_of(self.value(FieldId::SendUserName)),
                tags: tangram_config::normalize_tags(self.value(FieldId::Tags)),
                group: None,
                open_in_tab: super::open_in_tab_of(self.value(FieldId::OpenInTab)),
            },
            password,
            one_shot,
            forget_pin,
        })
    }
}

#[cfg(test)]
#[path = "rdp_form_tests.rs"]
mod tests;
