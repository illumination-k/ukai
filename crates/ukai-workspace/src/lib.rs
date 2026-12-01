//! The checkout an agent works in, as this machine reaches it: no network,
//! only its files and processes.
//!
//! [`checkout`] lists its files, runs commands in it, and diffs it;
//! [`flows`] reads and starts runs of ayaito flows there; [`terminal`] is a
//! shell in it, on a pseudo-terminal. The app uses these for a local agent's
//! project root, and `ukai-relay` for a gateway agent's workspace in its pod,
//! which the app then reaches through the gateway (`ukai-gateway-client`).

pub mod checkout;
pub mod flows;
pub mod terminal;
