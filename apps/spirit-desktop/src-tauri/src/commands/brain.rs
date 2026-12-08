//! Shared Brain commands: `stackspirit --json brain ...` on the Home gateway.
//!
//! Like history, these are explicit reads/actions on the validated client; the commands own
//! no StackSpirit rule (validation, argv and parsing live in `spirit-core`).

use spirit_core::stackspirit::brain::{
    BrainGraphView, BrainModelView, validate_brain_model, validate_brain_query,
    validate_brain_scope,
};
use spirit_core::stackspirit::{
    BrainRecallView, BrainReflectView, BrainSidecarView, BrainSnapshotView, BrainStatusView,
};
use tauri::State;

use crate::error::CommandResult;
use crate::state::AppState;

/// Sidecar state, hot-tier sizes and retained counts.
#[tauri::command]
pub async fn brain_status(
    state: State<'_, AppState>,
    scope: String,
) -> CommandResult<BrainStatusView> {
    validate_brain_scope(&scope)?;
    state.client()?.brain_status(&scope).await
}

/// The standing mental model plus `MEMORY.md` / `DECISIONS.md`.
#[tauri::command]
pub async fn brain_snapshot(
    state: State<'_, AppState>,
    scope: String,
) -> CommandResult<BrainSnapshotView> {
    validate_brain_scope(&scope)?;
    state.client()?.brain_snapshot(&scope).await
}

/// Recall search.
#[tauri::command]
pub async fn brain_recall(
    state: State<'_, AppState>,
    scope: String,
    query: String,
) -> CommandResult<BrainRecallView> {
    validate_brain_scope(&scope)?;
    let query = validate_brain_query(&query)?;
    state.client()?.brain_recall(&scope, &query).await
}

/// The Brain as a nodes/edges graph; an optional query highlights the matching subgraph.
#[tauri::command]
pub async fn brain_graph(
    state: State<'_, AppState>,
    scope: String,
    query: Option<String>,
) -> CommandResult<BrainGraphView> {
    validate_brain_scope(&scope)?;
    let query = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        Some(query) => Some(validate_brain_query(query)?),
        None => None,
    };
    state.client()?.brain_graph(&scope, query.as_deref()).await
}

/// Refreshes the standing mental model.
#[tauri::command]
pub async fn brain_reflect(
    state: State<'_, AppState>,
    scope: String,
) -> CommandResult<BrainReflectView> {
    validate_brain_scope(&scope)?;
    state.client()?.brain_reflect(&scope).await
}

/// The saved Brain / Hindsight model choice (the available list is the chat model list).
#[tauri::command]
pub async fn brain_model(state: State<'_, AppState>) -> CommandResult<BrainModelView> {
    state.client()?.brain_model().await
}

/// Sets the Brain model to `provider/model` or `local-only` and syncs Hindsight.
#[tauri::command]
pub async fn brain_model_set(
    state: State<'_, AppState>,
    model: String,
) -> CommandResult<BrainModelView> {
    let model = validate_brain_model(&model)?;
    state.client()?.brain_model_set(&model).await
}

/// Installs the Hindsight sidecar.
#[tauri::command]
pub async fn brain_install(
    state: State<'_, AppState>,
    scope: String,
) -> CommandResult<BrainSidecarView> {
    validate_brain_scope(&scope)?;
    state.client()?.brain_install(&scope).await
}

#[cfg(test)]
mod tests {
    use spirit_core::fixtures::{Scenario, capacity_report, fleet_status};
    use spirit_core::stackspirit::{MockStackspiritClient, StackspiritClient};

    #[tokio::test]
    async fn mock_client_serves_the_brain_views() {
        let client = MockStackspiritClient::new(
            fleet_status(Scenario::Idle).expect("fleet status"),
            capacity_report(Scenario::Idle).expect("capacity"),
        );
        let status = client.brain_status("global").await.unwrap();
        assert_eq!(status.mode, "fail_open_local");
        assert!(client.brain_status("../x").await.is_err());
        assert!(client.brain_recall("demo", " ").await.is_err());
        let graph = client.brain_graph("global", Some("vps")).await.unwrap();
        assert_eq!(graph.scope, "global");
        assert!(client.brain_graph("../x", None).await.is_err());
        assert_eq!(client.brain_model().await.unwrap().mode, "unset");
        let set = client
            .brain_model_set("deepseek/deepseek-chat")
            .await
            .unwrap();
        assert_eq!(set.model.as_deref(), Some("deepseek/deepseek-chat"));
        assert_eq!(
            client.brain_model_set("local-only").await.unwrap().mode,
            "local_only"
        );
        assert!(client.brain_model_set("bad model").await.is_err());
    }
}
