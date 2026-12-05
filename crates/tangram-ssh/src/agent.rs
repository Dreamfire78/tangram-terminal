//! Connection to an SSH agent: Windows OpenSSH agent (named pipe), Unix `SSH_AUTH_SOCK`.

use std::time::Duration;

use russh::keys::agent::client::{AgentClient, AgentStream};

use crate::error::AgentProblem;
use crate::params::IdentityAgent;

pub(crate) type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// Time allowed to reach the agent (it is local; anything longer means it hangs).
pub(crate) const AGENT_TIMEOUT: Duration = Duration::from_secs(5);

/// Agent path for `sel`, or `None` if no agent is to be used / none is configured.
pub(crate) fn agent_path(sel: &IdentityAgent) -> Option<String> {
    match sel {
        IdentityAgent::None => None,
        IdentityAgent::Path(p) if p.eq_ignore_ascii_case("none") => None,
        IdentityAgent::Path(p) if p == "SSH_AUTH_SOCK" => env_sock(),
        IdentityAgent::Path(p) => Some(p.clone()),
        IdentityAgent::Default => {
            #[cfg(windows)]
            {
                Some(env_sock().unwrap_or_else(|| crate::params::WINDOWS_AGENT_PIPE.to_owned()))
            }
            #[cfg(not(windows))]
            {
                env_sock()
            }
        }
    }
}

fn env_sock() -> Option<String> {
    std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Connects to the agent. `Ok(None)`: no agent configured; `Err`: configured but not reachable
/// (structured, for the auth summary).
pub(crate) async fn connect(sel: &IdentityAgent) -> Result<Option<Agent>, AgentProblem> {
    let Some(path) = agent_path(sel) else {
        return Ok(None);
    };
    match tokio::time::timeout(AGENT_TIMEOUT, open(&path)).await {
        Ok(Ok(a)) => Ok(Some(a)),
        Ok(Err(e)) => Err(AgentProblem::Unreachable(e.to_string())),
        Err(_) => Err(AgentProblem::NotResponding),
    }
}

#[cfg(windows)]
async fn open(path: &str) -> Result<Agent, russh::keys::Error> {
    Ok(AgentClient::connect_named_pipe(path).await?.dynamic())
}

#[cfg(unix)]
async fn open(path: &str) -> Result<Agent, russh::keys::Error> {
    Ok(AgentClient::connect_uds(path).await?.dynamic())
}

#[cfg(not(any(windows, unix)))]
async fn open(_path: &str) -> Result<Agent, russh::keys::Error> {
    Err(russh::keys::Error::AgentFailure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_paths_and_none() {
        assert_eq!(agent_path(&IdentityAgent::None), None);
        assert_eq!(agent_path(&IdentityAgent::Path("none".into())), None);
        assert_eq!(
            agent_path(&IdentityAgent::Path("/tmp/agent.sock".into())),
            Some("/tmp/agent.sock".into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_is_openssh_pipe_or_env() {
        let expected = env_sock().unwrap_or_else(|| crate::params::WINDOWS_AGENT_PIPE.into());
        assert_eq!(agent_path(&IdentityAgent::Default), Some(expected));
    }
}
