//! What a role or a feature adds to the server: tools beside the server's
//! own and what the agent is told about them. A secretary's tools, a
//! researcher's procedure, and the tools that run flows are each one
//! [`Kit`]; the server asks every kit it was given in turn, so adding a role
//! is a kit, not another field and another branch in each method.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use serde_json::Value;

use super::{Role, flows, researcher, secretary};

/// What a tool call came to: the text for the agent, `Err` when it failed;
/// `None` when the tool is not the kit's.
pub type Outcome<'a> = Pin<Box<dyn Future<Output = Option<Result<String, String>>> + 'a>>;

/// Tools the server offers beside its own, and what it tells the agent of
/// them.
pub trait Kit {
    /// Appended to the server's instructions for the checkout at `root`;
    /// `knowledge` says whether the gateway's notes are offered too.
    fn instructions(&self, root: &Path, knowledge: bool) -> String;

    /// The tools on offer.
    fn tools(&self) -> Vec<Value> {
        Vec::new()
    }

    /// The outcome of `tool` called with `arguments` in `root`.
    fn call<'a>(&'a self, root: &'a Path, tool: &'a str, arguments: &'a Value) -> Outcome<'a> {
        let _ = (root, tool, arguments);
        Box::pin(async { None })
    }
}

/// What the relay appends to the agent's system prompt for `role`, for
/// agents that take one (`sessionCapabilities.systemPrompt` in ACP): the
/// role itself, which the instructions of its kit only imply. A secretary's
/// needs `gateway`, without which it has no tools.
pub fn system_prompt(role: Role, gateway: bool) -> Option<String> {
    match role {
        Role::Worker => None,
        Role::Secretary => gateway.then(secretary::system_prompt),
        Role::Researcher => Some(researcher::system_prompt()),
    }
}

/// The secretary's tools, answered by the gateway.
pub struct Secretary(pub Box<dyn secretary::Secretary>);

impl Kit for Secretary {
    fn instructions(&self, _root: &Path, _knowledge: bool) -> String {
        secretary::instructions()
    }

    fn tools(&self) -> Vec<Value> {
        secretary::tools().to_vec()
    }

    fn call<'a>(&'a self, _root: &'a Path, tool: &'a str, arguments: &'a Value) -> Outcome<'a> {
        Box::pin(secretary::call(self.0.as_ref(), tool, arguments))
    }
}

/// A researcher's procedure; it has no tools of its own.
pub struct Researcher;

impl Kit for Researcher {
    fn instructions(&self, root: &Path, knowledge: bool) -> String {
        researcher::instructions(root, knowledge)
    }
}

impl Kit for flows::Offer {
    fn instructions(&self, _root: &Path, _knowledge: bool) -> String {
        flows::instructions(self)
    }

    fn tools(&self) -> Vec<Value> {
        flows::tools(self)
    }

    fn call<'a>(&'a self, root: &'a Path, tool: &'a str, arguments: &'a Value) -> Outcome<'a> {
        Box::pin(flows::call(root, self, tool, arguments))
    }
}
