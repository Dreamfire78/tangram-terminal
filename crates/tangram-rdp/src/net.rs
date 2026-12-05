//! The network client CredSSP gets: none.
//!
//! IronRDP hands every network request of the authentication layer (Kerberos KDC, KDC proxy over HTTPS) to a
//! `NetworkClient` the application provides. Tangram only connects where the user sends it (CLAUDE.md, no
//! hidden network access), so this client refuses every request. With `kerberos_config: None` the connector
//! runs CredSSP in pure NTLM mode and never asks; the refusal is the safety net if that ever changes.

use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{ConnectorResult, general_err};

/// Refuses every request (Kerberos/KDC is not used).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNetwork;

impl ironrdp_tokio::NetworkClient for NoNetwork {
    async fn send(&mut self, request: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        // Only the protocol is reported: the URL names the KDC the server pointed us to.
        let _ = request;
        Err(general_err!(
            "network access of the authentication layer (Kerberos/KDC) is disabled in Tangram Terminal"
        ))
    }
}
