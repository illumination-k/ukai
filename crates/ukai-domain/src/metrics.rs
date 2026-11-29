//! What each turn of a session took — time, tokens, tool calls — to find
//! where agents spend their turns (see "ターンのメトリクス" in
//! `docs/design.md`): a [`TurnRecord`] per turn, which `ukai-store` keeps,
//! and the summaries it answers with. Folding a session's events into
//! records, and sending and reading them, is `ukai_acp::metrics`'s.

use serde::{Deserialize, Serialize};

/// One turn, as [`Recorder`] measured it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnRecord {
    pub session_id: Option<String>,
    pub agent: Option<String>,
    /// The model and reasoning effort the agent's settings named at the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When the turn started, in milliseconds since the Unix epoch.
    pub started_at_ms: u64,
    /// The agent's stop reason, or `failed` / `closed`.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub duration_ms: u64,
    /// From the start until the agent's first message, thought, or tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_output_ms: Option<u64>,
    /// Spent streaming the agent's reasoning.
    pub thinking_ms: u64,
    /// Spent streaming the agent's reply.
    pub message_ms: u64,
    /// Spent waiting for the user to answer permission requests.
    pub permission_ms: u64,
    pub tools: Vec<ToolRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
    /// The latest context use and cumulative cost the agent reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// The turn was running before the pane joined it, so it started earlier.
    #[serde(default, skip_serializing_if = "is_false")]
    pub joined: bool,
    /// The connection dropped during the turn; its times include the gap.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reconnected: bool,
}

/// A tool call of a turn, the agent's own or one of its subagents'.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRecord {
    pub kind: String,
    pub title: String,
    /// `completed`, `failed`, or the status it had when the turn ended.
    pub status: String,
    /// From the call until it completed or failed; `None` if it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The tool call that started the subagent making this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// The tokens the agent says the turn took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_write: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub used: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's signature")]
fn is_false(value: &bool) -> bool {
    !value
}

/// Count, total, mean, median, 90th percentile, and maximum of some
/// durations, in milliseconds; all 0 when there are none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spread {
    pub count: u64,
    pub total: u64,
    pub mean: u64,
    pub median: u64,
    pub p90: u64,
    pub max: u64,
}

impl Spread {
    pub fn of(values: impl IntoIterator<Item = u64>) -> Self {
        let mut values: Vec<u64> = values.into_iter().collect();
        values.sort_unstable();
        let Some(&max) = values.last() else {
            return Self::default();
        };
        let count = values.len();
        let total: u64 = values.iter().sum();
        // Nearest rank: the smallest value at least `p` of them do not exceed.
        let rank = |p: usize| {
            let at = (count * p).div_ceil(100).saturating_sub(1);
            values.get(at).copied().unwrap_or(max)
        };
        Self {
            count: count as u64,
            total,
            mean: total / count as u64,
            median: rank(50),
            p90: rank(90),
            max,
        }
    }
}

/// Where the turns' time went, summed over them, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Split {
    /// Before the agent's first output.
    pub waiting: u64,
    pub thinking: u64,
    pub message: u64,
    /// The agent's own tool calls (a subagent's run inside the call that
    /// started it).
    pub tools: u64,
    pub permission: u64,
    /// The rest: between events, or tool calls running alongside each other
    /// counted once too often.
    pub other: u64,
}

impl Split {
    /// Each part, in the order they are shown.
    pub fn parts(&self) -> [(&'static str, u64); 6] {
        [
            ("waiting", self.waiting),
            ("thinking", self.thinking),
            ("reply", self.message),
            ("tools", self.tools),
            ("permission", self.permission),
            ("other", self.other),
        ]
    }

    pub fn total(&self) -> u64 {
        self.parts().iter().map(|(_, ms)| ms).sum()
    }
}

/// The tokens of the turns that say, summed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenTotals {
    /// How many turns said.
    pub turns: u64,
    pub input: u64,
    pub output: u64,
    pub thought: u64,
    pub cached_read: u64,
    pub cached_write: u64,
}

impl TokenTotals {
    /// The share of input read from the cache, if any input was counted.
    pub fn cache_share(&self) -> Option<f64> {
        (self.input > 0).then(|| self.cached_read as f64 / self.input as f64)
    }
}

/// Some turns, summed up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub turns: u64,
    pub sessions: u64,
    /// How many turns ended each way, most first.
    pub outcomes: Vec<(String, u64)>,
    pub duration: Spread,
    pub first_output: Spread,
    pub split: Split,
    pub tokens: TokenTotals,
    /// The latest cumulative cost of each session, summed, in the currency
    /// they report; `None` when none does, or they report more than one.
    pub cost: Option<(f64, String)>,
}

impl Summary {
    /// How many turns ended `outcome`.
    pub fn ended(&self, outcome: &str) -> u64 {
        self.outcomes
            .iter()
            .filter(|(name, _)| name == outcome)
            .map(|(_, count)| count)
            .sum()
    }
}

/// The turns that share a key, such as an agent or a model.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub summary: Summary,
}

/// One kind of tool call across the turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolKind {
    pub kind: String,
    pub calls: u64,
    pub failed: u64,
    /// Of the calls that finished.
    pub spread: Spread,
}

/// A tool call that took long, for the list of the slowest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowCall {
    pub kind: String,
    pub title: String,
    pub duration_ms: u64,
    pub session: Option<String>,
}

/// What some turns took, as the store sums them up over all of them, with
/// the newest of them as they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnsSummary {
    pub summary: Summary,
    /// Most turns first.
    pub agents: Vec<Group>,
    pub models: Vec<Group>,
    /// Most time first.
    pub tools: Vec<ToolKind>,
    /// Slowest first.
    pub slowest: Vec<SlowCall>,
    /// Newest first.
    pub recent: Vec<TurnRecord>,
}

/// The wire form of a turn, as `ukai.metrics.v1` carries it.
pub mod wire {
    use ukai_proto::metrics::v1 as pb;

    use crate::mirror::mirror;

    use super::{
        Context, Group, SlowCall, Split, Spread, Summary, TokenTotals, Tokens, ToolKind,
        ToolRecord, TurnRecord, TurnsSummary,
    };

    impl From<TurnRecord> for pb::Turn {
        fn from(turn: TurnRecord) -> Self {
            Self {
                session: turn.session_id.unwrap_or_default(),
                agent: turn.agent,
                model: turn.model,
                effort: turn.effort,
                started_at_ms: turn.started_at_ms,
                outcome: turn.outcome,
                error: turn.error,
                duration_ms: turn.duration_ms,
                first_output_ms: turn.first_output_ms,
                thinking_ms: turn.thinking_ms,
                message_ms: turn.message_ms,
                permission_ms: turn.permission_ms,
                tools: turn
                    .tools
                    .into_iter()
                    .map(|tool| pb::ToolCall {
                        kind: tool.kind,
                        title: tool.title,
                        status: tool.status,
                        duration_ms: tool.duration_ms,
                        parent: tool.parent,
                    })
                    .collect(),
                tokens: turn.tokens.map(|tokens| pb::Tokens {
                    total: tokens.total,
                    input: tokens.input,
                    output: tokens.output,
                    thought: tokens.thought,
                    cached_read: tokens.cached_read,
                    cached_write: tokens.cached_write,
                }),
                context: turn.context.map(|context| pb::Context {
                    used: context.used,
                    size: context.size,
                    cost: context.cost,
                    currency: context.currency,
                }),
                joined: turn.joined,
                reconnected: turn.reconnected,
            }
        }
    }

    impl From<pb::Turn> for TurnRecord {
        fn from(turn: pb::Turn) -> Self {
            Self {
                session_id: Some(turn.session).filter(|session| !session.is_empty()),
                agent: turn.agent,
                model: turn.model,
                effort: turn.effort,
                started_at_ms: turn.started_at_ms,
                outcome: turn.outcome,
                error: turn.error,
                duration_ms: turn.duration_ms,
                first_output_ms: turn.first_output_ms,
                thinking_ms: turn.thinking_ms,
                message_ms: turn.message_ms,
                permission_ms: turn.permission_ms,
                tools: turn
                    .tools
                    .into_iter()
                    .map(|tool| ToolRecord {
                        kind: tool.kind,
                        title: tool.title,
                        status: tool.status,
                        duration_ms: tool.duration_ms,
                        parent: tool.parent,
                    })
                    .collect(),
                tokens: turn.tokens.map(|tokens| Tokens {
                    total: tokens.total,
                    input: tokens.input,
                    output: tokens.output,
                    thought: tokens.thought,
                    cached_read: tokens.cached_read,
                    cached_write: tokens.cached_write,
                }),
                context: turn.context.map(|context| Context {
                    used: context.used,
                    size: context.size,
                    cost: context.cost,
                    currency: context.currency,
                }),
                joined: turn.joined,
                reconnected: turn.reconnected,
            }
        }
    }

    mirror!(
        Spread,
        pb::Spread {
            count,
            total,
            mean,
            median,
            p90,
            max
        }
    );

    impl From<Summary> for pb::Summary {
        fn from(s: Summary) -> Self {
            Self {
                turns: s.turns,
                sessions: s.sessions,
                outcomes: s
                    .outcomes
                    .into_iter()
                    .map(|(outcome, count)| pb::Outcome { outcome, count })
                    .collect(),
                duration: Some(s.duration.into()),
                first_output: Some(s.first_output.into()),
                split: Some(pb::Split {
                    waiting: s.split.waiting,
                    thinking: s.split.thinking,
                    message: s.split.message,
                    tools: s.split.tools,
                    permission: s.split.permission,
                    other: s.split.other,
                }),
                tokens: Some(pb::TokenTotals {
                    turns: s.tokens.turns,
                    input: s.tokens.input,
                    output: s.tokens.output,
                    thought: s.tokens.thought,
                    cached_read: s.tokens.cached_read,
                    cached_write: s.tokens.cached_write,
                }),
                cost: s
                    .cost
                    .map(|(amount, currency)| pb::Cost { amount, currency }),
            }
        }
    }

    impl From<pb::Summary> for Summary {
        fn from(s: pb::Summary) -> Self {
            let split = s.split.unwrap_or_default();
            let tokens = s.tokens.unwrap_or_default();
            Self {
                turns: s.turns,
                sessions: s.sessions,
                outcomes: s
                    .outcomes
                    .into_iter()
                    .map(|o| (o.outcome, o.count))
                    .collect(),
                duration: s.duration.unwrap_or_default().into(),
                first_output: s.first_output.unwrap_or_default().into(),
                split: Split {
                    waiting: split.waiting,
                    thinking: split.thinking,
                    message: split.message,
                    tools: split.tools,
                    permission: split.permission,
                    other: split.other,
                },
                tokens: TokenTotals {
                    turns: tokens.turns,
                    input: tokens.input,
                    output: tokens.output,
                    thought: tokens.thought,
                    cached_read: tokens.cached_read,
                    cached_write: tokens.cached_write,
                },
                // An empty currency: more than one, so no sum.
                cost: s
                    .cost
                    .filter(|cost| !cost.currency.is_empty())
                    .map(|cost| (cost.amount, cost.currency)),
            }
        }
    }

    impl From<Group> for pb::Group {
        fn from(g: Group) -> Self {
            Self {
                name: g.name,
                summary: Some(g.summary.into()),
            }
        }
    }

    impl From<pb::Group> for Group {
        fn from(g: pb::Group) -> Self {
            Self {
                name: g.name,
                summary: g.summary.unwrap_or_default().into(),
            }
        }
    }

    impl From<TurnsSummary> for pb::SummarizeResponse {
        fn from(s: TurnsSummary) -> Self {
            Self {
                summary: Some(s.summary.into()),
                agents: s.agents.into_iter().map(Into::into).collect(),
                models: s.models.into_iter().map(Into::into).collect(),
                tools: s
                    .tools
                    .into_iter()
                    .map(|k| pb::ToolKind {
                        kind: k.kind,
                        calls: k.calls,
                        failed: k.failed,
                        spread: Some(k.spread.into()),
                    })
                    .collect(),
                slowest: s
                    .slowest
                    .into_iter()
                    .map(|c| pb::SlowCall {
                        kind: c.kind,
                        title: c.title,
                        duration_ms: c.duration_ms,
                        session: c.session.unwrap_or_default(),
                    })
                    .collect(),
                recent: s.recent.into_iter().map(Into::into).collect(),
            }
        }
    }

    impl From<pb::SummarizeResponse> for TurnsSummary {
        fn from(s: pb::SummarizeResponse) -> Self {
            Self {
                summary: s.summary.unwrap_or_default().into(),
                agents: s.agents.into_iter().map(Into::into).collect(),
                models: s.models.into_iter().map(Into::into).collect(),
                tools: s
                    .tools
                    .into_iter()
                    .map(|k| ToolKind {
                        kind: k.kind,
                        calls: k.calls,
                        failed: k.failed,
                        spread: k.spread.unwrap_or_default().into(),
                    })
                    .collect(),
                slowest: s
                    .slowest
                    .into_iter()
                    .map(|c| SlowCall {
                        kind: c.kind,
                        title: c.title,
                        duration_ms: c.duration_ms,
                        session: Some(c.session).filter(|s| !s.is_empty()),
                    })
                    .collect(),
                recent: s.recent.into_iter().map(Into::into).collect(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::none(&[], Spread::default())]
    #[case::one(&[5], Spread { count: 1, total: 5, mean: 5, median: 5, p90: 5, max: 5 })]
    #[case::ten(
        &[10, 1, 9, 2, 8, 3, 7, 4, 6, 5],
        Spread { count: 10, total: 55, mean: 5, median: 5, p90: 9, max: 10 },
    )]
    fn spreads_durations(#[case] values: &[u64], #[case] expected: Spread) {
        assert_eq!(Spread::of(values.iter().copied()), expected);
    }
}
