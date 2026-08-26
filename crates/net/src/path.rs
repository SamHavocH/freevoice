//! Which route a connection ended up using, logged as a structured metric.

use freevoice_core::PeerId;
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConnectionPath {
    Direct,
    DirectIpv6,
    Relayed,
}

impl fmt::Display for ConnectionPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ConnectionPath::Direct => "direct",
            ConnectionPath::DirectIpv6 => "direct_ipv6",
            ConnectionPath::Relayed => "relayed",
        };
        write!(f, "{s}")
    }
}

pub fn log_path_used(peer: PeerId, path: ConnectionPath) {
    tracing::info!(peer = %peer, path = %path, "connection established");
}
