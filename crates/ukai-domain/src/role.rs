//! What a gateway agent is there for: one value, set by `role` in
//! `gateway.toml`, handed to its pod as [`ROLE_ENV`] and to the relay's MCP
//! server as `--role`, so the gateway and the relay decide by the same thing.
//!
//! A role is not another kind of agent: it is the same agent with other
//! instructions and tools (the relay's) and other permissions (the
//! gateway's). Adding one is a variant here, what the relay tells and offers
//! it, and which of the gateway's services it may ask (`Role::may`).

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

/// The agent container's environment variable naming the agent's role,
/// absent for a [`Role::Worker`].
pub const ROLE_ENV: &str = "UKAI_ROLE";

/// What the agent behind a relay is there for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// It works in the checkout: the default.
    #[default]
    Worker,
    /// It keeps track of the other workspaces and hands them work (see
    /// "秘書" in `docs/design.md`).
    Secretary,
    /// It gathers what bears on the project from outside it (see "調査係" in
    /// `docs/design.md`).
    Researcher,
}

/// What a role may do beyond its own workspace, which the gateway checks
/// before answering a pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    /// Read and prompt the other workspaces' sessions, start sessions, and
    /// keep schedules (`WorkspaceSecretary`).
    Workspaces,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Worker, Role::Secretary, Role::Researcher];

    /// The name `gateway.toml`, [`ROLE_ENV`], and `--role` use.
    pub fn name(self) -> &'static str {
        match self {
            Role::Worker => "worker",
            Role::Secretary => "secretary",
            Role::Researcher => "researcher",
        }
    }

    /// Whether the agent changes the checkout, and so is told about showing
    /// servers, reviewing its changes, and running flows. A secretary hands
    /// work off and a researcher reads rather than doing it.
    pub fn works_in_checkout(self) -> bool {
        self == Role::Worker
    }

    /// Whether the role may do `grant`.
    pub fn may(self, grant: Grant) -> bool {
        match grant {
            Grant::Workspaces => self == Role::Secretary,
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A role name that is none of [`Role::ALL`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown role `{0}`: expected worker, secretary, or researcher")]
pub struct UnknownRole(pub String);

impl FromStr for Role {
    type Err = UnknownRole;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Role::ALL
            .into_iter()
            .find(|role| role.name() == name)
            .ok_or_else(|| UnknownRole(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::worker(Role::Worker)]
    #[case::secretary(Role::Secretary)]
    #[case::researcher(Role::Researcher)]
    fn names_round_trip(#[case] role: Role) {
        assert_eq!(role.name().parse::<Role>(), Ok(role));
        assert_eq!(role.to_string(), role.name());
    }

    #[test]
    fn refuses_an_unknown_name() {
        assert_eq!(
            "librarian".parse::<Role>(),
            Err(UnknownRole("librarian".to_owned()))
        );
    }

    #[rstest]
    #[case::worker(Role::Worker, true, false)]
    #[case::secretary(Role::Secretary, false, true)]
    #[case::researcher(Role::Researcher, false, false)]
    fn decides_what_a_role_does(
        #[case] role: Role,
        #[case] works_in_checkout: bool,
        #[case] workspaces: bool,
    ) {
        assert_eq!(role.works_in_checkout(), works_in_checkout);
        assert_eq!(role.may(Grant::Workspaces), workspaces);
    }
}
