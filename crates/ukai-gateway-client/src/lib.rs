//! What a gateway agent offers besides its ACP session, as ukai reaches it
//! through `ukai-gateway`: from the app with the agent's headers, and from an
//! agent pod with its relay's token (each endpoint's `for_workspace`).
//!
//! The gateway's gRPC services are called as gRPC-Web over reqwest
//! (`grpc`), each about one agent ([`AgentEndpoint`]); what is not RPC (a
//! report's bytes, a tunnel to a port, a terminal) is HTTP or a WebSocket
//! next to the agent's `/acp`.
//!
//! [`reports`], [`ports`], [`schedules`], and [`knowledge`] are the reports
//! the agent writes, which stay in its pod and are read back, the servers it
//! runs there, reached through a tunnel, the schedules the gateway runs, and
//! the knowledge it keeps of its repository. [`checkout`], [`flows`], and
//! [`terminal`] are where any agent works, here (`ukai-workspace`) or in a
//! gateway agent's pod; [`metrics`], [`secretary`], [`restart`], and
//! [`gateways`] are the rest.
//!
//! What these exchange with a relay or a gateway (the types, their wire
//! forms, and the rules both ends check) is `ukai-domain`'s; this crate is
//! the side that connects.

pub mod checkout;
pub mod flows;
mod gateway;
pub mod gateways;
mod grpc;
pub mod knowledge;
pub mod metrics;
pub mod ports;
pub mod reports;
pub mod restart;
pub mod schedules;
pub mod secretary;
pub mod terminal;

pub use checkout::Checkout;
pub use flows::Flows;
pub use gateway::{AgentEndpoint, endpoint_base};
pub use gateways::{GatewayAgent, GatewayEndpoint};
pub use ports::{PortsEndpoint, Tunnel};
pub use reports::ReportsEndpoint;
pub use restart::RestartEndpoint;
