//! What ukai's parts say to each other, and the rules they all check it by.
//!
//! The app, `ukai-relay`, `ukai-gateway`, and `ukai-store` exchange notes,
//! schedules, reports, reviews, and the rest. Each module here holds one of
//! those: the types, how they go over the wire (`ukai-proto`'s messages, or
//! JSON), the paths a relay serves them at, and what a valid one is, so that
//! the part that sends one and the part that keeps it agree.
//!
//! Nothing here connects to anything: no HTTP client, no ACP, no async
//! runtime. Reaching an agent is `ukai-acp`'s, a gateway
//! `ukai-gateway-client`'s, and a checkout `ukai-workspace`'s; what a pane
//! shows is `ukai-core`'s.

pub mod annotation;
pub mod checkout;
pub mod flow;
pub mod heartbeat;
pub mod knowledge;
pub mod mcp_servers;
pub mod metrics;
mod mirror;
pub mod ports;
pub mod publication;
pub mod relay;
pub mod report;
pub mod review;
pub mod role;
pub mod schedule;
pub mod secret;
pub mod secretary;
pub mod terminal;
