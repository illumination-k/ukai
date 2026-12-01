//! How the gateway and the relay in a workspace's pod find each other: the
//! port the relay listens on and the environment the gateway gives the
//! agent's container. Both sides read these, so they cannot drift apart.
//! What the relay serves at each path is in the module of what it serves
//! (`report::REPORTS_PATH`, `ports::PORTS_PATH`, …); a role is
//! [`crate::role::ROLE_ENV`].

/// Where the relay serves ACP and the rest in the pod: `ws://<pod ip>:7070/acp`.
pub const RELAY_PORT: u16 = 7070;

/// The agent container's environment variable holding the relay's token,
/// which the relay asks clients for and shows the gateway, and its MCP
/// server reads to reach the gateway.
pub const RELAY_TOKEN_ENV: &str = "UKAI_RELAY_TOKEN";

/// The agent container's environment variable holding where the gateway is
/// reached from inside the cluster.
pub const GATEWAY_URL_ENV: &str = "UKAI_GATEWAY_URL";
