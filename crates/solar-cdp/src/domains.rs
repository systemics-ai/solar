use serde_json::{Value, json};

use crate::client::CdpClient;
use crate::protocol::{CdpError, KeyEventType, MouseButtonKind, MouseEventType, TargetInfo};

impl CdpClient {
    pub async fn create_target(&self, url: &str) -> Result<String, CdpError> {
        let res = self.send("Target.createTarget", json!({ "url": url })).await?;
        res.get("targetId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| CdpError::Protocol {
                code: -1,
                message: "Target.createTarget response missing targetId".into(),
            })
    }

    pub async fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let res = self
            .send("Target.closeTarget", json!({ "targetId": target_id }))
            .await?;
        Ok(res.get("success").and_then(Value::as_bool).unwrap_or(false))
    }

    pub async fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        self.send("Target.activateTarget", json!({ "targetId": target_id }))
            .await?;
        Ok(())
    }

    pub async fn attach_to_target(&self, target_id: &str) -> Result<String, CdpError> {
        let res = self
            .send(
                "Target.attachToTarget",
                json!({
                    "targetId": target_id,
                    "flatten": true
                }),
            )
            .await?;
        res.get("sessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| CdpError::Protocol {
                code: -1,
                message: "Target.attachToTarget response missing sessionId".into(),
            })
    }

    pub async fn get_targets(&self) -> Result<Vec<TargetInfo>, CdpError> {
        let res = self.send("Target.getTargets", json!({})).await?;
        let infos = res
            .get("targetInfos")
            .cloned()
            .unwrap_or_else(|| Value::Array(vec![]));
        Ok(serde_json::from_value(infos)?)
    }

    pub async fn page_enable(&self, session_id: &str) -> Result<(), CdpError> {
        self.send_session(session_id, "Page.enable", json!({}))
            .await?;
        Ok(())
    }

    pub async fn page_bring_to_front(&self, session_id: &str) -> Result<(), CdpError> {
        self.send_session(session_id, "Page.bringToFront", json!({}))
            .await?;
        Ok(())
    }

    pub async fn emulation_set_focus_emulation(
        &self,
        session_id: &str,
        enabled: bool,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Emulation.setFocusEmulationEnabled",
            json!({ "enabled": enabled }),
        )
        .await?;
        Ok(())
    }

    pub async fn browser_get_window_for_target(&self, target_id: &str) -> Result<i64, CdpError> {
        let res = self
            .send("Browser.getWindowForTarget", json!({ "targetId": target_id }))
            .await?;
        res.get("windowId")
            .and_then(Value::as_i64)
            .ok_or_else(|| CdpError::Protocol {
                code: -1,
                message: "Browser.getWindowForTarget response missing windowId".into(),
            })
    }

    pub async fn browser_set_window_bounds(
        &self,
        window_id: i64,
        width: u32,
        height: u32,
    ) -> Result<(), CdpError> {
        self.send(
            "Browser.setWindowBounds",
            json!({
                "windowId": window_id,
                "bounds": {
                    "left": 0,
                    "top": 0,
                    "width": width.max(320),
                    "height": height.max(240),
                    "windowState": "normal"
                }
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn page_navigate(&self, session_id: &str, url: &str) -> Result<(), CdpError> {
        self.send_session(session_id, "Page.navigate", json!({ "url": url }))
            .await?;
        Ok(())
    }

    pub async fn page_reload(&self, session_id: &str) -> Result<(), CdpError> {
        self.send_session(session_id, "Page.reload", json!({}))
            .await?;
        Ok(())
    }

    pub async fn page_history_navigate(
        &self,
        session_id: &str,
        delta: isize,
    ) -> Result<bool, CdpError> {
        let hist = self
            .send_session(session_id, "Page.getNavigationHistory", json!({}))
            .await?;
        let current_idx = hist
            .get("currentIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as isize;
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let next_idx = current_idx + delta;
        if next_idx < 0 || next_idx as usize >= entries.len() {
            return Ok(false);
        }
        if let Some(entry_id) = entries[next_idx as usize].get("id").and_then(Value::as_i64) {
            self.send_session(
                session_id,
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn emulation_set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        scale_factor: f64,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Emulation.setDeviceMetricsOverride",
            compute_viewport_metrics(width, height, scale_factor),
        )
        .await?;
        Ok(())
    }

    pub async fn emulation_set_color_scheme(
        &self,
        session_id: &str,
        dark: bool,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Emulation.setEmulatedMedia",
            json!({
                "features": [{
                    "name": "prefers-color-scheme",
                    "value": if dark { "dark" } else { "light" }
                }]
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn page_start_screencast(
        &self,
        session_id: &str,
        max_width: u32,
        max_height: u32,
        quality: u8,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": quality,
                "maxWidth": max_width,
                "maxHeight": max_height,
                "everyNthFrame": 1
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn page_stop_screencast(&self, session_id: &str) -> Result<(), CdpError> {
        let _ = self
            .send_session(session_id, "Page.stopScreencast", json!({}))
            .await;
        Ok(())
    }

    pub async fn page_screencast_ack(
        &self,
        session_id: &str,
        frame_session_id: i64,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Page.screencastFrameAck",
            json!({ "sessionId": frame_session_id }),
        )
        .await?;
        Ok(())
    }

    pub async fn page_capture_screenshot_png(&self, session_id: &str) -> Result<Vec<u8>, CdpError> {
        self.page_capture_screenshot(session_id, "png", None).await
    }

    pub async fn page_capture_screenshot_jpeg(
        &self,
        session_id: &str,
        quality: u8,
    ) -> Result<Vec<u8>, CdpError> {
        self.page_capture_screenshot(session_id, "jpeg", Some(quality))
            .await
    }

    async fn page_capture_screenshot(
        &self,
        session_id: &str,
        format: &str,
        quality: Option<u8>,
    ) -> Result<Vec<u8>, CdpError> {
        let mut params = json!({
            "format": format,
            "fromSurface": true
        });
        if let Some(q) = quality {
            params["quality"] = json!(q);
        }
        let res = self
            .send_session(session_id, "Page.captureScreenshot", params)
            .await?;
        let b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| CdpError::Protocol {
                code: -1,
                message: "captureScreenshot response missing data".into(),
            })?;
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| CdpError::Protocol {
                code: -1,
                message: format!("Invalid base64 screenshot: {e}"),
            })
    }

    pub async fn runtime_evaluate(
        &self,
        session_id: &str,
        expression: &str,
    ) -> Result<Value, CdpError> {
        let res = self
            .send_session(
                session_id,
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub async fn accessibility_get_tree(&self, session_id: &str) -> Result<Value, CdpError> {
        let _ = self
            .send_session(session_id, "Accessibility.enable", json!({}))
            .await;
        self.send_session(
            session_id,
            "Accessibility.getFullAXTree",
            json!({ "depth": 5 }),
        )
        .await
    }

    pub async fn input_mouse_event(
        &self,
        session_id: &str,
        event_type: MouseEventType,
        x: f64,
        y: f64,
        button: MouseButtonKind,
        click_count: i32,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Input.dispatchMouseEvent",
            json!({
                "type": event_type,
                "x": x,
                "y": y,
                "button": button,
                "clickCount": click_count
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn input_mouse_wheel(
        &self,
        session_id: &str,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), CdpError> {
        self.send_session(
            session_id,
            "Input.dispatchMouseEvent",
            json!({
                "type": MouseEventType::MouseWheel,
                "x": x,
                "y": y,
                "deltaX": delta_x,
                "deltaY": delta_y
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn input_key_event(
        &self,
        session_id: &str,
        event_type: KeyEventType,
        key: &str,
        text: Option<&str>,
        modifiers: i32,
    ) -> Result<(), CdpError> {
        self.input_key_event_with_commands(session_id, event_type, key, text, modifiers, &[])
            .await
    }

    pub async fn input_key_event_with_commands(
        &self,
        session_id: &str,
        event_type: KeyEventType,
        key: &str,
        text: Option<&str>,
        modifiers: i32,
        commands: &[&str],
    ) -> Result<(), CdpError> {
        let (code, vk) = dom_code_and_vk(key);
        let is_non_printable = matches!(
            key,
            "Backspace"
                | "Delete"
                | "Tab"
                | "Escape"
                | "ArrowLeft"
                | "ArrowUp"
                | "ArrowRight"
                | "ArrowDown"
                | "Home"
                | "End"
                | "PageUp"
                | "PageDown"
        );
        let effective_type = if matches!(event_type, KeyEventType::KeyDown)
            && (is_non_printable || !commands.is_empty())
        {
            KeyEventType::RawKeyDown
        } else {
            event_type
        };

        let mut payload = json!({
            "type": effective_type,
            "key": key,
            "modifiers": modifiers
        });
        if let Some(c) = code {
            payload["code"] = json!(c);
        }
        if let Some(vk_code) = vk {
            payload["windowsVirtualKeyCode"] = json!(vk_code);
            payload["nativeVirtualKeyCode"] = json!(vk_code);
        }
        if !is_non_printable && commands.is_empty() {
            if key == "Enter" && matches!(event_type, KeyEventType::KeyDown) {
                payload["text"] = json!("\r");
                payload["unmodifiedText"] = json!("\r");
            } else if let Some(t) = text
                && !t.is_empty()
                && !t.chars().all(|ch| ch.is_control())
            {
                payload["text"] = json!(t);
                payload["unmodifiedText"] = json!(t);
            }
        }
        if !commands.is_empty() && matches!(event_type, KeyEventType::KeyDown | KeyEventType::RawKeyDown) {
            payload["commands"] = json!(commands);
        }
        self.send_session(session_id, "Input.dispatchKeyEvent", payload)
            .await?;
        Ok(())
    }

    pub async fn input_insert_text(&self, session_id: &str, text: &str) -> Result<(), CdpError> {
        self.send_session(session_id, "Input.insertText", json!({ "text": text }))
            .await?;
        Ok(())
    }

    pub async fn browser_set_download_behavior(
        &self,
        download_path: &str,
    ) -> Result<(), CdpError> {
        self.send(
            "Browser.setDownloadBehavior",
            json!({
                "behavior": "allowAndName",
                "downloadPath": download_path,
                "eventsEnabled": true
            }),
        )
        .await?;
        Ok(())
    }
}

/// Compute coherent `Emulation.setDeviceMetricsOverride` parameters where screen dimensions
/// always contain the logical viewport (`screenWidth >= width`, `screenHeight >= height`).
pub fn compute_viewport_metrics(width: u32, height: u32, scale_factor: f64) -> Value {
    let w = width.max(320);
    let h = height.max(240);
    let scale = scale_factor.clamp(1.0, 2.0);
    let screen_w = (w + 160).max(1512);
    let screen_h = (h + 120).max(982);
    json!({
        "width": w,
        "height": h,
        "deviceScaleFactor": scale,
        "mobile": false,
        "screenWidth": screen_w,
        "screenHeight": screen_h,
        "positionX": 0,
        "positionY": 0,
        "screenOrientation": {
            "type": "landscapePrimary",
            "angle": 0
        }
    })
}

fn dom_code_and_vk(key: &str) -> (Option<&'static str>, Option<i32>) {
    match key {
        "Backspace" => (Some("Backspace"), Some(8)),
        "Tab" => (Some("Tab"), Some(9)),
        "Enter" => (Some("Enter"), Some(13)),
        "Escape" => (Some("Escape"), Some(27)),
        " " | "Space" => (Some("Space"), Some(32)),
        "PageUp" => (Some("PageUp"), Some(33)),
        "PageDown" => (Some("PageDown"), Some(34)),
        "End" => (Some("End"), Some(35)),
        "Home" => (Some("Home"), Some(36)),
        "ArrowLeft" => (Some("ArrowLeft"), Some(37)),
        "ArrowUp" => (Some("ArrowUp"), Some(38)),
        "ArrowRight" => (Some("ArrowRight"), Some(39)),
        "ArrowDown" => (Some("ArrowDown"), Some(40)),
        "Delete" => (Some("Delete"), Some(46)),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphabetic() {
                (None, Some(b.to_ascii_uppercase() as i32))
            } else if b.is_ascii_digit() {
                (None, Some(b as i32))
            } else {
                (None, None)
            }
        }
        _ => (None, None),
    }
}
