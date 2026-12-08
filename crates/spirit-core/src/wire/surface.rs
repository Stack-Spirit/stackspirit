//! Orchestrator cards. The merged v0.4 protocol adds an optional `node`; an installed
//! build may omit it and a v0.2 card legitimately has `None`. StackSpirit displays it
//! when present and never infers a node from its absence (`STACKSPIRIT-CONTRACT.md` §11.3.3).

use serde::{Deserialize, Serialize};

use crate::wire::enums::OrchestratorApp;
use crate::wire::ids::{NodeName, ProjectName, SessionId};

/// Join instructions for the three ways to reach an orchestrator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JoinInstructions {
    /// Command or steps for the desktop app.
    pub desktop: String,
    /// Command or steps for the phone.
    pub phone: String,
    /// Command for `stackspirit chat`.
    pub chat: String,
}

/// One orchestrator as shown by `stackspirit orchestrator ls` and the snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchestratorCard {
    /// Orchestrator name.
    pub name: String,
    /// Session the orchestrator uses.
    pub session_id: SessionId,
    /// Project the orchestrator is bound to, when any.
    pub project: Option<ProjectName>,
    /// App the orchestrator runs in.
    pub app: OrchestratorApp,
    /// `starting`, `running`, `stopped`, `degraded`, `node_offline` or `failed`.
    pub state: String,
    /// Node that runs the app; `None` for a home-hosted v0.2 orchestrator.
    #[serde(default)]
    pub node: Option<NodeName>,
    /// How to join from the three surfaces.
    pub join: JoinInstructions,
}
