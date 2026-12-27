//! Fixtures shared by the tests of the connections block.

use super::{
    Background, ConnView, EditForm, FieldId, FormField, Link, ListCtx, ManageItem, OpenRow,
    Section, Target, ValidateCtx, filter_manage, manage_items,
};
use eframe::egui;
use tangram_config::{Connections, OwnSsh, WslDistribution};
use tangram_config::{OwnConnections, SshConfig};
use tangram_i18n::Lang;
use tangram_i18n::{Text, t};
use tangram_ssh::ConnectionKey;

/// A text in German (the language of the assertions).
pub(super) trait De {
    fn de(&self) -> String;
    fn en(&self) -> String;
}

impl De for Text {
    fn de(&self) -> String {
        self.resolve_in(Lang::De)
    }
    fn en(&self) -> String {
        self.resolve_in(Lang::En)
    }
}

pub(super) fn key(name: &str, port: u16) -> ConnectionKey {
    ConnectionKey::new(name, "alice", "10.0.0.5", port)
}

pub(super) fn connections() -> Connections {
    let ssh = SshConfig::parse_str(
        "Host web\n HostName web.example.org\n User bob\n Port 2200\n ProxyJump jump\nHost db\n HostName db.example.org\n",
        std::path::Path::new("."),
        std::path::Path::new("."),
    );
    let own = OwnConnections {
        ssh: vec![
            OwnSsh {
                name: "build".into(),
                host: Some("build.example.org".into()),
                font_size: Some(14.0),
                ..OwnSsh::default()
            },
            OwnSsh {
                name: "db".into(),
                user: Some("root".into()),
                ..OwnSsh::default()
            },
        ],
        rdp: vec![tangram_config::OwnRdp {
            name: "pc01".into(),
            host: Some("pc01.example.org".into()),
            user: Some("ich".into()),
            domain: Some("FIRMA".into()),
            ..Default::default()
        }],
        ..OwnConnections::default()
    };
    Connections {
        ssh_config: ssh,
        own,
        ..Connections::default()
    }
}

pub(super) fn items(c: &Connections) -> Vec<ManageItem> {
    manage_items(&[], &[WslDistribution::new("Ubuntu", true)], c)
}

pub(super) fn vctx() -> ValidateCtx {
    ValidateCtx {
        own_names: vec!["build".into(), "db".into()],
        themes: vec!["One Half Dark".into()],
        rdp_names: vec!["pc01".into()],
    }
}

/// A view on the tab "Offen" (a new view starts on "Verwalten").
pub(super) fn open_view() -> ConnView {
    ConnView {
        section: Section::Open,
        ..ConnView::default()
    }
}

pub(super) fn field(f: &EditForm, id: FieldId) -> &FormField {
    f.fields.iter().find(|x| x.id == id).unwrap()
}

pub(super) fn set(f: &mut EditForm, id: FieldId, v: &str) {
    f.fields.iter_mut().find(|x| x.id == id).unwrap().value = v.to_owned();
}

pub(super) fn open_row(live: bool, ssh: bool) -> OpenRow {
    OpenRow {
        target: if ssh {
            Target::Ssh {
                name: if live { "web" } else { "db" }.into(),
                key: Some(key(if live { "web" } else { "db" }, 22)),
            }
        } else {
            Target::Wsl("Ubuntu".into())
        },
        title: "web".into(),
        detail: String::new(),
        status: t::conn::row_connected(),
        link: if live { Link::Up } else { Link::Down },
        live,
        blocks: 1,
        ended: 0,
        since: None,
        children: Vec::new(),
        helper: None,
        views: 0,
        background: Background::default(),
    }
}

pub(super) struct Fx {
    pub(super) c: Connections,
    pub(super) it: Vec<ManageItem>,
    pub(super) vis: Vec<usize>,
    pub(super) open: Vec<OpenRow>,
    pub(super) last: crate::sesslast::LastMap,
    v: ValidateCtx,
    secrets: Vec<String>,
    pub(super) flat: bool,
}

impl Fx {
    pub(super) fn new(search: &str) -> Self {
        let c = connections();
        let it = items(&c);
        let vis = filter_manage(&it, search);
        Self {
            c,
            it,
            vis,
            open: vec![open_row(true, true), open_row(false, true)],
            last: Default::default(),
            v: vctx(),
            secrets: vec!["db-pw".into(), "key".into()],
            flat: false,
        }
    }

    pub(super) fn cx(&self) -> ListCtx<'_> {
        ListCtx {
            open: &self.open,
            last: &self.last,
            manage: &self.it,
            visible: &self.vis,
            validate: &self.v,
            connections: &self.c,
            secret_names: &self.secrets,
            rdp_known_hosts: std::path::Path::new("nonexistent-rdp-known-hosts.toml"),
            rdp_one_shot_passwords: &[],
            spread: false,
            flat: self.flat,
            superputty_folder: "",
            files: &[],
        }
    }
}

pub(super) const NONE: egui::Modifiers = egui::Modifiers::NONE;
