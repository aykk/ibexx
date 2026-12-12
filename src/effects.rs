//! Effect types: every tool call is labelled by what it can do to the world,
//! and a policy decides whether it runs.

use crate::allowed::Allowed;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

/// What a tool call can do. Ordered from least to most dangerous.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Only observes the workspace. Safe to run unprompted and in parallel.
    Read,
    /// Changes files inside the workspace. Undoable through save points.
    Write,
    /// Talks to something outside this machine.
    Network,
    /// Cannot be undone by restoring a save point (arbitrary commands, external state).
    Irreversible,
}

impl Effect {
    pub const ALL: [Effect; 4] = [
        Effect::Read,
        Effect::Write,
        Effect::Network,
        Effect::Irreversible,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Write => "write",
            Effect::Network => "network",
            Effect::Irreversible => "irreversible",
        }
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Effect {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Effect::Read),
            "write" => Ok(Effect::Write),
            "network" => Ok(Effect::Network),
            "irreversible" => Ok(Effect::Irreversible),
            other => Err(format!(
                "unknown effect `{other}` (expected read, write, network or irreversible)"
            )),
        }
    }
}

/// The gate's verdict on one tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// The policy allows this effect without asking.
    AutoAllowed,
    /// The approver was asked and said yes.
    Approved,
    /// The person allowed this for good in this project, some time before.
    Remembered,
    /// Not allowed: the approver said no, or there was nobody to ask.
    Denied,
}

impl Decision {
    pub fn allowed(self) -> bool {
        !matches!(self, Decision::Denied)
    }
}

/// Asked when an effect is not auto-allowed. Receives the tool name, its
/// arguments and the effect; returns whether to proceed.
pub type Approver = Arc<dyn Fn(&str, &Value, Effect) -> bool + Send + Sync>;

/// Says at the moment of a call whether an effect runs without asking: a
/// gate the person can change while the agent works.
pub type Live = Arc<dyn Fn(Effect) -> bool + Send + Sync>;

/// Which effects run without asking, and who to ask about the rest.
#[derive(Clone)]
pub struct Policy {
    auto_allow: BTreeSet<Effect>,
    /// asked in place of the fixed set, when there is one
    live: Option<Live>,
    approver: Option<Approver>,
    /// what the person allowed for good in this project
    allowed: Option<Arc<Allowed>>,
}

impl Policy {
    /// Reads run freely; everything else needs an approver.
    pub fn read_only() -> Self {
        Self::allowing([Effect::Read])
    }

    /// Auto-allow exactly the given effects.
    pub fn allowing(effects: impl IntoIterator<Item = Effect>) -> Self {
        Policy {
            auto_allow: effects.into_iter().collect(),
            live: None,
            approver: None,
            allowed: None,
        }
    }

    /// Ask this at every call which effects run without asking, in place
    /// of the fixed set. A fixed set is read once, when a turn begins: a
    /// switch the person flipped mid-turn then only counted from their next
    /// message on.
    pub fn with_live(mut self, live: Live) -> Self {
        self.live = Some(live);
        self
    }

    /// Look in what the person allowed for good before asking them again.
    pub fn with_allowed(mut self, allowed: Arc<Allowed>) -> Self {
        self.allowed = Some(allowed);
        self
    }

    pub fn with_approver(mut self, approver: Approver) -> Self {
        self.approver = Some(approver);
        self
    }

    pub fn auto_allows(&self, effect: Effect) -> bool {
        match &self.live {
            Some(live) => live(effect),
            None => self.auto_allow.contains(&effect),
        }
    }

    /// Whether this call would run with nobody asked: its effect runs
    /// without asking, or the person allowed it for good in this project.
    pub fn unasked(&self, tool: &str, args: &Value, effect: Effect) -> bool {
        self.auto_allows(effect)
            || self
                .allowed
                .as_ref()
                .is_some_and(|allowed| allowed.covers(tool, args))
    }

    /// Ask the approver, whatever runs without asking: a hook of the
    /// person's wanted this call asked about.
    pub fn ask(&self, tool: &str, args: &Value, effect: Effect) -> Decision {
        match &self.approver {
            Some(ask) if ask(tool, args, effect) => Decision::Approved,
            _ => Decision::Denied,
        }
    }

    /// As [`Policy::decide`], for a call that reaches outside the project
    /// folder: that its effect runs without asking does not cover it, and the
    /// person is asked. What they allowed for good still stands. Where there
    /// is nobody to ask, as in a run with no terminal, it is decided as any
    /// other call: a run that was allowed everything is not stopped by it.
    pub fn decide_outside(&self, tool: &str, args: &Value, effect: Effect) -> Decision {
        if self
            .allowed
            .as_ref()
            .is_some_and(|allowed| allowed.covers(tool, args))
        {
            return Decision::Remembered;
        }
        match &self.approver {
            Some(ask) if ask(tool, args, effect) => Decision::Approved,
            Some(_) => Decision::Denied,
            None => self.decide(tool, args, effect),
        }
    }

    pub fn decide(&self, tool: &str, args: &Value, effect: Effect) -> Decision {
        if self.auto_allows(effect) {
            return Decision::AutoAllowed;
        }
        if self
            .allowed
            .as_ref()
            .is_some_and(|allowed| allowed.covers(tool, args))
        {
            return Decision::Remembered;
        }
        match &self.approver {
            Some(ask) if ask(tool, args, effect) => Decision::Approved,
            _ => Decision::Denied,
        }
    }
}

impl fmt::Debug for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Policy")
            .field("auto_allow", &self.auto_allow)
            .field("approver", &self.approver.is_some())
            .finish()
    }
}
