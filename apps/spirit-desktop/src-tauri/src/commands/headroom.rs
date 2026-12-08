//! Headroom sidecar commands: `stackspirit --json headroom ...` on the Home gateway.
//!
//! The commands own no StackSpirit rule; argv and parsing live in `spirit-core`.

use spirit_core::stackspirit::HeadroomStatusView;
use tauri::State;

use crate::error::CommandResult;
use crate::state::AppState;

/// Enabled/healthy state, mode and token savings.
#[tauri::command]
pub async fn headroom_status(state: State<'_, AppState>) -> CommandResult<HeadroomStatusView> {
    state.client()?.headroom_status().await
}

/// Enables or disables fail-open routing through the proxy.
#[tauri::command]
pub async fn headroom_toggle(
    state: State<'_, AppState>,
    enabled: bool,
) -> CommandResult<HeadroomStatusView> {
    state.client()?.headroom_toggle(enabled).await
}

/// Installs the sidecar with `uv tool install headroom-ai`.
#[tauri::command]
pub async fn headroom_install(state: State<'_, AppState>) -> CommandResult<HeadroomStatusView> {
    state.client()?.headroom_install().await
}

#[cfg(test)]
mod tests {
    use spirit_core::fixtures::{Scenario, capacity_report, fleet_status};
    use spirit_core::stackspirit::{MockStackspiritClient, StackspiritClient};

    #[tokio::test]
    async fn mock_client_serves_headroom_views() {
        let client = MockStackspiritClient::new(
            fleet_status(Scenario::Idle).expect("fleet status"),
            capacity_report(Scenario::Idle).expect("capacity"),
        );
        assert!(!client.headroom_status().await.unwrap().routing);
        assert!(client.headroom_toggle(true).await.unwrap().enabled);
    }
}
