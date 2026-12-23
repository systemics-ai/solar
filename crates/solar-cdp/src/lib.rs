pub mod client;
pub mod domains;
pub mod protocol;

pub use client::CdpClient;
pub use protocol::{
    BrowserVersionInfo, CdpError, CdpEvent, CdpIncomingMessage, CdpRequest, KeyEventType,
    MouseButtonKind, MouseEventType, TargetInfo,
};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serializes_session_scoped_cdp_request() {
        let req = CdpRequest {
            id: 42,
            method: "Page.navigate".into(),
            params: Some(json!({ "url": "https://example.com" })),
            session_id: Some("sess-1".into()),
        };
        let raw = serde_json::to_value(&req).unwrap();
        assert_eq!(raw["id"], 42);
        assert_eq!(raw["method"], "Page.navigate");
        assert_eq!(raw["sessionId"], "sess-1");
        assert_eq!(raw["params"]["url"], "https://example.com");
    }

    #[test]
    fn parses_cdp_event_and_error_responses() {
        let event_json = r#"{"method":"Page.screencastFrame","params":{"sessionId":7},"sessionId":"tab-1"}"#;
        let msg: CdpIncomingMessage = serde_json::from_str(event_json).unwrap();
        assert!(msg.id.is_none());
        assert_eq!(msg.method.as_deref(), Some("Page.screencastFrame"));
        assert_eq!(msg.session_id.as_deref(), Some("tab-1"));

        let err_json = r#"{"id":9,"error":{"code":-32000,"message":"Target closed"}}"#;
        let err_msg: CdpIncomingMessage = serde_json::from_str(err_json).unwrap();
        assert_eq!(err_msg.id, Some(9));
        assert_eq!(err_msg.error.unwrap().message, "Target closed");
    }

    #[test]
    fn viewport_metrics_enforce_realistic_screen_bounds_and_scale() {
        let m = domains::compute_viewport_metrics(1014, 829, 2.0);
        assert_eq!(m["width"], 1014);
        assert_eq!(m["height"], 829);
        assert_eq!(m["deviceScaleFactor"], 2.0);
        assert_eq!(m["positionX"], 0);
        assert_eq!(m["positionY"], 0);
        assert!(m["screenWidth"].as_u64().unwrap() >= 1014);
        assert!(m["screenHeight"].as_u64().unwrap() >= 829);
        assert_eq!(m["screenOrientation"]["type"], "landscapePrimary");

        // Large external display viewport must still have screen >= viewport
        let wide = domains::compute_viewport_metrics(2560, 1440, 3.5);
        assert_eq!(wide["deviceScaleFactor"], 2.0);
        assert!(wide["screenWidth"].as_u64().unwrap() >= 2560);
        assert!(wide["screenHeight"].as_u64().unwrap() >= 1440);
    }
}
