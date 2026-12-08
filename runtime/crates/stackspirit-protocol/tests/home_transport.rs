use stackspirit_protocol::{HomeBridgeInfo, HomeTransportKind, is_loopback_literal};

#[test]
fn loopback_literals_only() {
    for ok in ["127.0.0.1", "127.9.9.9", "::1"] {
        assert!(is_loopback_literal(ok), "{ok}");
    }
    for bad in ["0.0.0.0", "::", "localhost", "10.0.0.1", "example.com", ""] {
        assert!(!is_loopback_literal(bad), "{bad}");
    }
}

#[test]
fn bridge_info_round_trips_without_a_token() {
    let info = HomeBridgeInfo {
        transport: HomeTransportKind::Relay,
        local_addr: "127.0.0.1:5000".to_owned(),
        remote_port: 4096,
    };
    let json = serde_json::to_string(&info).unwrap();
    assert!(json.contains("\"relay\"") && !json.contains("token"));
    assert_eq!(serde_json::from_str::<HomeBridgeInfo>(&json).unwrap(), info);
}
