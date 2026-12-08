//! The home-published owner in the node endpoint document.
//!
//! The agent cannot open the home database, but it holds the one authenticated connection to
//! it. The owner is read through the agent's own socket with the read-only `session_resume`
//! tool (no takeover), which answers the session's `SessionOwner`. Nothing is invented: no
//! agent, an offline home, a cached answer or a refusal all leave `owner: null`.

use std::time::Duration;

use serde_json::{Value, json};
use stackspirit_protocol::{EndpointAccess, OrchestratorEndpoint, OwnershipState, SessionOwner};

use super::*;
use crate::socket::{SocketRequest, SocketResponse, owner_over_socket};

/// How long the endpoint waits for the home's answer.
const OWNER_READ_TIMEOUT: Duration = Duration::from_secs(5);

impl OrchestratorHost {
    /// Fills `owner` and `access` of a live endpoint from the home's current owner.
    pub(super) fn report_home_owner(&self, name: &str, endpoint: &mut OrchestratorEndpoint) {
        if !endpoint.state.is_live() || endpoint.url.is_none() {
            return;
        }
        let Ok(Some(binding)) = self.resolve_current_binding(name) else {
            return;
        };
        if binding.session != endpoint.session_id {
            return;
        }
        let request = SocketRequest::ToolCall {
            request_id: "endpoint-owner".to_owned(),
            surface: binding.surface,
            session: binding.session,
            tool: "session_resume".to_owned(),
            arguments: json!({"limit": 1}),
        };
        let Some(response) = owner_over_socket(&self.state_dir, &request, OWNER_READ_TIMEOUT) else {
            return;
        };
        let Some(owner) = owner_from_response(&response).filter(|owner| owner.session_id == endpoint.session_id) else {
            return;
        };
        // Write access needs this app's own surface to be the home owner AND a live
        // node-local lease for the same surface; anything else is read-only.
        if owner.state == OwnershipState::Active
            && owner
                .surface_id
                .as_ref()
                .is_some_and(|surface| self.lease_held_by(name, surface))
        {
            endpoint.access = EndpointAccess::Owner;
        }
        endpoint.owner = Some(owner);
    }
}

/// Extracts the owner from a live `session_resume` result.
///
/// A cached read carries a second content item naming when it was stored; it is not the
/// home's current owner and is ignored.
fn owner_from_response(response: &SocketResponse) -> Option<SessionOwner> {
    let SocketResponse::ToolResult {
        result: Some(result),
        error: None,
        ..
    } = response
    else {
        return None;
    };
    let content = result.get("content")?.as_array()?;
    if content.len() != 1 || result.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let document: Value = serde_json::from_str(content[0].get("text")?.as_str()?).ok()?;
    let owner = document.get("owner")?;
    if owner.is_null() {
        return None;
    }
    serde_json::from_value(owner.clone()).ok()
}
