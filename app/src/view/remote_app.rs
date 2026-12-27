//! The app side of the remote sources: the link of a `Source::Remote` on the app's SSH
//! manager and helpers.

use std::path::PathBuf;
use std::sync::Arc;

use tangram_config::Config;
use tangram_i18n::t;
use tangram_layout::Source;
use tangram_ssh::{ConnState, ConnectionKey, HostParams, PromptPolicy, SshManager};

use super::remote::{FailedLink, FailedProvider, HelperLink, HubLink, HubProvider, SshPort};
use super::source::{Provider, Waker};
use crate::remote::Remote;

/// The provider of a remote source; `None` for sources that are not remote (this version
/// cannot provide them). With `connect`, connects the SSH connection without prompts if it is not up
/// (like a restored SSH terminal: a password is only asked for after "Verbinden"); without (a block of a
/// loaded workspace) it waits for "Verbinden". Never blocks.
pub(crate) fn provider(
    source: &Source,
    remote: &mut Remote,
    config: &Config,
    ssh_dir: Option<&PathBuf>,
    waker: &Waker,
    connect: bool,
) -> Option<Box<dyn Provider>> {
    let name = source.remote_connection()?;
    let run_as = source.run_as().map(run_as_of);
    Some(
        match link_for(name, run_as, remote, config, ssh_dir, waker) {
            Ok(link) => {
                if connect {
                    link.connect(false);
                }
                Box::new(HubProvider::new(link))
            }
            Err(why) => Box::new(FailedProvider::new(FailedLink::new(name, why))),
        },
    )
}

/// The hub's form of a block's user.
pub(crate) fn run_as_of(r: &tangram_layout::RunAs) -> tangram_remote::RunAs {
    let via = match r.via {
        tangram_layout::Via::Sudo => tangram_remote::Via::Sudo,
        tangram_layout::Via::Su => tangram_remote::Via::Su,
    };
    tangram_remote::RunAs::new(r.user.clone(), via)
}

/// The block's form of the hub's user.
pub(crate) fn block_run_as(r: &tangram_remote::RunAs) -> tangram_layout::RunAs {
    let via = match r.via {
        tangram_remote::Via::Sudo => tangram_layout::Via::Sudo,
        tangram_remote::Via::Su => tangram_layout::Via::Su,
    };
    tangram_layout::RunAs::new(r.user.clone(), via)
}

fn link_for(
    name: &str,
    run_as: Option<tangram_remote::RunAs>,
    remote: &mut Remote,
    config: &Config,
    ssh_dir: Option<&PathBuf>,
    waker: &Waker,
) -> Result<Arc<HubLink>, String> {
    let resolved = config.connections.resolve_ssh(name).map_err(|e| {
        t::blocks::unresolved_connection(
            e.text().resolve(),
            tangram_config::putty::display_name(name),
        )
        .resolve()
    })?;
    let mgr = remote.manager(waker)?;
    let helpers = remote.helpers(waker)?;
    let params = crate::remote::host_params(&resolved, ssh_dir);
    let key = ConnectionKey::of(&params);
    // The helper settings of the connection are looked up by this name, also when
    // no SSH block uses it.
    remote
        .helper_names
        .entry(key.clone())
        .or_insert_with(|| name.to_owned());
    let port = ManagerPort {
        mgr,
        params,
        key: key.clone(),
        asked: Arc::clone(&remote.view_connects),
    };
    Ok(Arc::new(HubLink::as_user(
        name,
        key,
        run_as,
        helpers,
        Box::new(port),
    )))
}

/// The SSH connection of a link on the app's manager.
struct ManagerPort {
    mgr: Arc<SshManager>,
    params: HostParams,
    key: ConnectionKey,
    /// Where an interactive connect is noted for the SSH terminal blocks of the connection.
    asked: Arc<std::sync::Mutex<Vec<ConnectionKey>>>,
}

impl SshPort for ManagerPort {
    fn state(&self) -> Option<ConnState> {
        self.mgr.state(&self.key)
    }

    fn connect(&self, interactive: bool) {
        if interactive && let Ok(mut a) = self.asked.lock() {
            a.push(self.key.clone());
        }
        let policy = if interactive {
            PromptPolicy::Interactive
        } else {
            PromptPolicy::NoPrompts
        };
        self.mgr.connect(&self.params, policy);
    }
}
