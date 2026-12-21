use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, trace, warn};

use crate::protocol::{BrowserVersionInfo, CdpError, CdpEvent, CdpIncomingMessage, CdpRequest};

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>>>;

/// Multiplexed async Chrome DevTools Protocol client supporting both
/// browser-level commands and session-scoped tab commands over a single WebSocket.
#[derive(Clone)]
pub struct CdpClient {
    ws_url: String,
    next_id: Arc<AtomicU64>,
    outbound_tx: mpsc::UnboundedSender<String>,
    pending: PendingMap,
    events_tx: broadcast::Sender<CdpEvent>,
}

impl CdpClient {
    /// Poll `http://127.0.0.1:<port>/json/version` until Chromium's DevTools server is ready.
    pub async fn discover_ws_url(port: u16, timeout: Duration) -> Result<BrowserVersionInfo, CdpError> {
        let endpoint = format!("http://127.0.0.1:{port}/json/version");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(800))
            .build()
            .map_err(|e| CdpError::Http(e.to_string()))?;

        let deadline = tokio::time::Instant::now() + timeout;
        let mut last_err = String::from("DevTools endpoint did not respond");

        while tokio::time::Instant::now() < deadline {
            match client.get(&endpoint).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let info: BrowserVersionInfo = resp
                        .json()
                        .await
                        .map_err(|e| CdpError::Http(e.to_string()))?;
                    return Ok(info);
                }
                Ok(resp) => {
                    last_err = format!("HTTP {}", resp.status());
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }

        Err(CdpError::Http(format!(
            "Timed out discovering Chromium CDP at {endpoint}: {last_err}"
        )))
    }

    pub async fn connect(ws_url: impl Into<String>) -> Result<Self, CdpError> {
        let ws_url = ws_url.into();
        let (ws_stream, _) = tokio_tungstenite::connect_async(&ws_url)
            .await
            .map_err(|e| CdpError::WebSocket(e.to_string()))?;

        let (mut ws_sink, mut ws_source) = ws_stream.split();
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (events_tx, _) = broadcast::channel::<CdpEvent>(512);

        // Writer task
        tokio::spawn(async move {
            while let Some(payload) = outbound_rx.recv().await {
                if let Err(err) = ws_sink.send(Message::Text(payload.into())).await {
                    warn!("CDP WebSocket write error: {err}");
                    break;
                }
            }
            let _ = ws_sink.close().await;
        });

        // Reader task
        let pending_reader = Arc::clone(&pending);
        let events_reader = events_tx.clone();
        tokio::spawn(async move {
            while let Some(frame) = ws_source.next().await {
                match frame {
                    Ok(Message::Text(text)) => {
                        match serde_json::from_str::<CdpIncomingMessage>(&text) {
                            Ok(msg) => {
                                if let Some(id) = msg.id {
                                    let responder = pending_reader.lock().await.remove(&id);
                                    if let Some(tx) = responder {
                                        let outcome = if let Some(err) = msg.error {
                                            Err(CdpError::Protocol {
                                                code: err.code,
                                                message: err.message,
                                            })
                                        } else {
                                            Ok(msg.result.unwrap_or(Value::Null))
                                        };
                                        let _ = tx.send(outcome);
                                    }
                                } else if let Some(method) = msg.method {
                                    trace!(method = %method, "CDP event received");
                                    let _ = events_reader.send(CdpEvent {
                                        method,
                                        params: msg.params.unwrap_or(Value::Null),
                                        session_id: msg.session_id,
                                    });
                                }
                            }
                            Err(err) => {
                                debug!("Ignoring unparseable CDP message: {err}");
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        debug!("CDP WebSocket closed by Chromium");
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!("CDP WebSocket read error: {err}");
                        break;
                    }
                }
            }

            // Fail any in-flight requests cleanly on disconnect
            let mut guard = pending_reader.lock().await;
            for (_, tx) in guard.drain() {
                let _ = tx.send(Err(CdpError::ChannelClosed("disconnect".into())));
            }
        });

        Ok(Self {
            ws_url,
            next_id: Arc::new(AtomicU64::new(1)),
            outbound_tx,
            pending,
            events_tx,
        })
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        self.events_tx.subscribe()
    }

    pub async fn send(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.send_inner(None, method, Some(params)).await
    }

    pub async fn send_session(
        &self,
        session_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        self.send_inner(Some(session_id.to_owned()), method, Some(params))
            .await
    }

    async fn send_inner(
        &self,
        session_id: Option<String>,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, CdpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = CdpRequest {
            id,
            method: method.to_owned(),
            params,
            session_id,
        };
        let encoded = serde_json::to_string(&request)?;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        if self.outbound_tx.send(encoded).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(CdpError::ChannelClosed(method.to_owned()));
        }

        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CdpError::ChannelClosed(method.to_owned())),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(CdpError::Timeout(method.to_owned()))
            }
        }
    }
}
