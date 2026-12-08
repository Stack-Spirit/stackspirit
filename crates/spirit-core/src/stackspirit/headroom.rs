//! The Headroom sidecar read model: `stackspirit --json headroom status|enable|disable|install`.
//!
//! Also holds the pure, fail-open routing decision for compatible provider wire formats: the
//! proxy is used only when it is enabled *and* healthy, otherwise the provider URL is kept.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::SpiritError;

/// `headroom status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadroomStatusView {
    /// The user enabled routing.
    pub enabled: bool,
    /// The `headroom` binary runs on the Home.
    pub installed: bool,
    /// The proxy answered its health probe.
    pub healthy: bool,
    /// `cache`: prior turns stay byte-faithful.
    pub mode: String,
    /// Tokens saved so far.
    pub tokens_saved: u64,
    /// `compressed / original`, when there has been traffic.
    pub compression_ratio: Option<f64>,
    /// Deterministic compressors in use.
    pub compressors: Vec<String>,
    /// True only when provider traffic is actually routed through the proxy. `false` while no
    /// caller uses `headroom_route`, even if the sidecar is enabled and healthy.
    pub routing: bool,
}

/// Provider wire formats Headroom can proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadroomWire {
    /// Anthropic Messages.
    AnthropicMessages,
    /// OpenAI chat completions / responses.
    OpenAi,
    /// Anything else: always bypassed.
    Other,
}

/// Returns the proxy base URL to use for `wire`, or `None` to go straight to the provider.
/// Fail-open: disabled, unhealthy, unknown status or an incompatible wire all bypass.
pub fn headroom_route(
    status: Option<&HeadroomStatusView>,
    wire: HeadroomWire,
    proxy_base_url: &str,
) -> Option<String> {
    let status = status?;
    let compatible = !matches!(wire, HeadroomWire::Other);
    (compatible && status.enabled && status.installed && status.healthy)
        .then(|| proxy_base_url.to_owned())
}

/// Parses a `headroom` JSON status document.
pub fn parse_headroom_status(bytes: &[u8]) -> Result<HeadroomStatusView, SpiritError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|err| SpiritError::parse("headroom status", err))?;
    if !value.is_object() {
        return Err(SpiritError::parse(
            "headroom status",
            "expected a JSON object",
        ));
    }
    let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
    Ok(HeadroomStatusView {
        enabled: flag("enabled"),
        installed: flag("installed"),
        healthy: flag("healthy"),
        mode: value
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("cache")
            .to_owned(),
        tokens_saved: value
            .get("tokens_saved")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        compression_ratio: value
            .get("compression_ratio")
            .and_then(Value::as_f64)
            .filter(|r| r.is_finite()),
        compressors: value
            .get("compressors")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        routing: flag("routing"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(enabled: bool, healthy: bool) -> HeadroomStatusView {
        parse_headroom_status(
            format!(
                r#"{{"enabled":{enabled},"installed":true,"healthy":{healthy},"mode":"cache","tokens_saved":9,"compression_ratio":0.5,"compressors":["SmartCrusher"]}}"#
            )
            .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn parses_status() {
        let view = status(true, true);
        assert_eq!(view.tokens_saved, 9);
        assert_eq!(view.compression_ratio, Some(0.5));
        assert!(parse_headroom_status(b"[]").is_err());
    }

    #[test]
    fn routes_only_when_enabled_healthy_and_compatible() {
        let url = "http://127.0.0.1:8787";
        let up = status(true, true);
        assert_eq!(
            headroom_route(Some(&up), HeadroomWire::OpenAi, url).as_deref(),
            Some(url)
        );
        assert!(headroom_route(Some(&up), HeadroomWire::Other, url).is_none());
        assert!(headroom_route(Some(&status(true, false)), HeadroomWire::OpenAi, url).is_none());
        assert!(headroom_route(Some(&status(false, true)), HeadroomWire::OpenAi, url).is_none());
        assert!(headroom_route(None, HeadroomWire::AnthropicMessages, url).is_none());
    }
}
