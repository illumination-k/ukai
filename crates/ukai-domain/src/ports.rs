//! Ports a gateway agent's workspace listens on, as its relay lists them,
//! with the previews the agent asked the user to look at. Reading the
//! listing and tunnelling to a port is `ukai_gateway_client::ports`'s.

use serde::{Deserialize, Serialize};
use ukai_proto::gateway::v1 as gw;

/// Where a relay lists what listens in its pod (JSON, for the gateway).
pub const PORTS_PATH: &str = "/ports";

/// Suffix of an agent's ACP endpoint under which `/<port>` upgrades to a
/// WebSocket carrying one TCP connection to that port in the workspace.
pub const FORWARD_PATH: &str = "/forward";

/// How many previews a listing carries at most, newest last.
pub const PREVIEWS_KEPT: usize = 20;

/// What a relay or gateway answers at [`PORTS_PATH`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortListing {
    /// TCP ports something in the workspace listens on, lowest first; the
    /// relay's own is left out.
    pub ports: Vec<ListeningPort>,
    /// What the agent asked the user to look at, oldest first.
    #[serde(default)]
    pub previews: Vec<Preview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListeningPort {
    pub port: u16,
    /// The name of the process listening, when the relay could tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

/// A page the agent asked the user to look at: a server it started in the
/// workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub port: u16,
    /// Where on that server to start: `/`-prefixed, with any query.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When it was asked for, in milliseconds since the epoch by the pod's
    /// clock; a client compares it only with other previews' times.
    pub at: u64,
}

/// `path` as a preview may start at: `/`-prefixed and naming nothing but a
/// path and query on the same server, so it can only be appended to an
/// origin. Empty means the root. `None` for anything else, such as a full URL.
pub fn preview_path(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return Some("/".to_owned());
    }
    let valid = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control);
    valid.then(|| path.to_owned())
}

impl From<PortListing> for gw::PortListing {
    fn from(listing: PortListing) -> Self {
        Self {
            ports: listing
                .ports
                .into_iter()
                .map(|port| gw::ListeningPort {
                    port: port.port.into(),
                    process: port.process,
                })
                .collect(),
            previews: listing
                .previews
                .into_iter()
                .map(|preview| gw::Preview {
                    port: preview.port.into(),
                    path: preview.path,
                    title: preview.title,
                    at: preview.at,
                })
                .collect(),
        }
    }
}

/// A listing from the wire names a port no machine has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} is not a port")]
pub struct NotAPort(pub u32);

impl TryFrom<gw::PortListing> for PortListing {
    type Error = NotAPort;

    fn try_from(listing: gw::PortListing) -> Result<Self, NotAPort> {
        let port = |port: u32| u16::try_from(port).map_err(|_| NotAPort(port));
        Ok(Self {
            ports: listing
                .ports
                .into_iter()
                .map(|listening| {
                    Ok(ListeningPort {
                        port: port(listening.port)?,
                        process: listening.process,
                    })
                })
                .collect::<Result<_, NotAPort>>()?,
            previews: listing
                .previews
                .into_iter()
                .map(|preview| {
                    Ok(Preview {
                        port: port(preview.port)?,
                        path: preview.path,
                        title: preview.title,
                        at: preview.at,
                    })
                })
                .collect::<Result<_, NotAPort>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::empty("", Some("/"))]
    #[case::root("/", Some("/"))]
    #[case::path("/docs/index.html?x=1#top", Some("/docs/index.html?x=1#top"))]
    #[case::relative("docs", None)]
    #[case::url("http://evil.example/", None)]
    #[case::scheme_relative("//evil.example/", None)]
    #[case::backslash("/\\evil.example", None)]
    #[case::newline("/a\r\nHost: x", None)]
    fn previews_start_at_a_path_of_the_same_server(
        #[case] path: &str,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(preview_path(path).as_deref(), expected);
    }

    #[test]
    fn listings_round_trip() {
        let listing = PortListing {
            ports: vec![
                ListeningPort {
                    port: 3000,
                    process: Some("node".into()),
                },
                ListeningPort {
                    port: 8000,
                    process: None,
                },
            ],
            previews: vec![Preview {
                port: 3000,
                path: "/".into(),
                title: None,
                at: 1,
            }],
        };
        let json = serde_json::to_string(&listing).unwrap_or_default();
        assert!(!json.contains("null"), "{json}");
        assert_eq!(
            serde_json::from_str::<PortListing>(&json).ok(),
            Some(listing)
        );
        assert_eq!(
            serde_json::from_str::<PortListing>(r#"{"ports":[]}"#).ok(),
            Some(PortListing::default())
        );
    }
}
