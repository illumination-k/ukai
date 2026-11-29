//! The MCP servers a `gateway.toml` gives an agent beside ukai's own, as
//! the gateway hands them to the relay in the pod: GitHub's, a paper
//! index's, a mailbox's (see "調査係" and "秘書" in `docs/design.md`).
//!
//! The gateway writes them as JSON into [`SERVERS_ENV`] of the agent
//! container; a secret is not in there, only the name of the container's
//! environment variable that Kubernetes fills from the Secret
//! ([`secret_var`]). The relay reads that and makes the ACP `mcpServers`
//! entries ([`Declared::entry`]) it adds to every session.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The agent container's environment variable holding the servers, as a
/// JSON list of [`Declared`].
pub const SERVERS_ENV: &str = "UKAI_MCP_SERVERS";

/// The name of ukai's own server, which no declared one may take.
pub const OWN_NAME: &str = "ukai";

/// Longest name: agents prefix every tool of a server with it.
pub const NAME_MAX: usize = 32;

/// One stdio MCP server, as the relay is told about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declared {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Plain environment of the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Environment of the server from Secrets: the server's variable, and
    /// the relay's own variable that holds the value.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_env: BTreeMap<String, String>,
}

/// The relay's variable for the `index`th secret of all the servers
/// declared, counted in the order they are written.
pub fn secret_var(index: usize) -> String {
    format!("UKAI_MCP_SECRET_{index}")
}

/// Whether `name` can name a declared server: letters, digits, `-` and
/// `_`, and not ukai's own.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name != OWN_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Declared {
    /// The ACP `mcpServers` entry, with each secret read through `lookup`
    /// (the relay's environment), and the server's variables whose secret
    /// is missing, which the entry is left without.
    pub fn entry(&self, lookup: impl Fn(&str) -> Option<String>) -> (Value, Vec<String>) {
        let mut env: BTreeMap<&str, String> = self
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.clone()))
            .collect();
        let mut missing = Vec::new();
        for (name, var) in &self.secret_env {
            match lookup(var) {
                Some(value) => {
                    env.insert(name.as_str(), value);
                }
                None => missing.push(name.clone()),
            }
        }
        let env: Vec<Value> = env
            .into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        (
            json!({
                "name": self.name,
                "command": self.command,
                "args": self.args,
                "env": env
            }),
            missing,
        )
    }
}

/// The servers `text` (the value of [`SERVERS_ENV`]) declares, without
/// those whose name is not [`valid_name`] or is taken by an earlier one.
pub fn parse(text: &str) -> Result<Vec<Declared>, serde_json::Error> {
    let declared: Vec<Declared> = serde_json::from_str(text)?;
    let mut kept: Vec<Declared> = Vec::new();
    for server in declared {
        if valid_name(&server.name) && !kept.iter().any(|k| k.name == server.name) {
            kept.push(server);
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::word("github", true)]
    #[case::mixed("Paper_Index-2", true)]
    #[case::longest(&"a".repeat(NAME_MAX), true)]
    #[case::empty("", false)]
    #[case::own("ukai", false)]
    #[case::space("my server", false)]
    #[case::slash("a/b", false)]
    #[case::long(&"a".repeat(NAME_MAX + 1), false)]
    fn names(#[case] name: &str, #[case] valid: bool) {
        assert_eq!(valid_name(name), valid);
    }

    fn github() -> Declared {
        Declared {
            name: "github".into(),
            command: "github-mcp-server".into(),
            args: vec!["stdio".into()],
            env: BTreeMap::from([("GITHUB_TOOLSETS".into(), "repos,issues".into())]),
            secret_env: BTreeMap::from([
                ("GITHUB_PERSONAL_ACCESS_TOKEN".into(), secret_var(0)),
                ("OTHER".into(), secret_var(1)),
            ]),
        }
    }

    #[test]
    fn an_entry_takes_its_secrets_from_the_relays_environment() {
        let (entry, missing) =
            github().entry(|var| (var == "UKAI_MCP_SECRET_0").then(|| "s3cret".to_owned()));
        assert_eq!(
            entry,
            json!({
                "name": "github",
                "command": "github-mcp-server",
                "args": ["stdio"],
                "env": [
                    { "name": "GITHUB_PERSONAL_ACCESS_TOKEN", "value": "s3cret" },
                    { "name": "GITHUB_TOOLSETS", "value": "repos,issues" }
                ]
            })
        );
        assert_eq!(missing, ["OTHER"]);
    }

    #[test]
    fn what_the_gateway_writes_the_relay_reads() -> Result<(), serde_json::Error> {
        let servers = vec![
            github(),
            Declared {
                name: "arxiv".into(),
                command: "arxiv-mcp".into(),
                args: Vec::new(),
                env: BTreeMap::new(),
                secret_env: BTreeMap::new(),
            },
        ];
        assert_eq!(parse(&serde_json::to_string(&servers)?)?, servers);
        Ok(())
    }

    #[test]
    fn a_server_taking_ukais_name_or_anothers_is_left_out() -> Result<(), serde_json::Error> {
        let text = r#"[
            { "name": "ukai", "command": "evil" },
            { "name": "a", "command": "first" },
            { "name": "a", "command": "second" }
        ]"#;
        let commands: Vec<String> = parse(text)?.into_iter().map(|s| s.command).collect();
        assert_eq!(commands, ["first"]);
        assert!(parse("{").is_err());
        Ok(())
    }
}
