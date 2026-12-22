//! Rust-side streaming chat path (design addendum 1 / escalation ladder step b).
//!
//! The primary chat path is the frontend fetching llama-server directly over
//! loopback SSE. This module is the approved architecture-level fallback: a
//! `chat_stream` command performs the HTTP request and forwards chunks to the
//! frontend as Tauri events, and `chat_cancel` terminates the connection
//! authoritatively from the Rust side. Both paths share one frontend contract
//! (a stream of token chunks plus a terminal status).

use std::collections::HashMap;
use std::sync::Mutex;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::Emitter;
use tokio_util_shim::CancellationFlag;

use crate::errors::{AppError, ErrorCode};

/// Minimal cancellation primitive so we do not pull in tokio-util.
mod tokio_util_shim {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[derive(Clone, Default)]
    pub struct CancellationFlag(Arc<AtomicBool>);

    impl CancellationFlag {
        pub fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
        pub fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }
}

enum Slot {
    Active(CancellationFlag),
    /// Cancel-before-register tombstone. `chat_cancel` can arrive while the
    /// frontend is still subscribing, before `register` inserts a flag.
    /// Consumed by `register` so the request is not opened.
    Cancelled,
}

#[derive(Default)]
pub struct ChatStreams {
    active: Mutex<HashMap<String, Slot>>,
}

impl ChatStreams {
    fn register(&self, stream_id: &str) -> CancellationFlag {
        let flag = CancellationFlag::default();
        let mut guard = self.active.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(guard.get(stream_id), Some(Slot::Cancelled)) {
            flag.cancel();
        }
        guard.insert(stream_id.to_string(), Slot::Active(flag.clone()));
        flag
    }

    fn unregister(&self, stream_id: &str) {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(stream_id);
    }

    pub fn cancel(&self, stream_id: &str) {
        let mut guard = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let already_tracked = match guard.get(stream_id) {
            Some(Slot::Active(flag)) => {
                flag.cancel();
                true
            }
            Some(Slot::Cancelled) => true,
            None => false,
        };
        if !already_tracked {
            guard.insert(stream_id.to_string(), Slot::Cancelled);
        }
    }

    /// Drop a cancel-before-register tombstone for a stream that will never
    /// be started (`chat_stream` is skipped after a Stop during listener
    /// registration), so no `register`/`unregister` pair will ever consume
    /// it. A no-op for active streams: their flag stays cancelled and
    /// `unregister` removes the slot when the stream ends.
    pub fn abandon(&self, stream_id: &str) {
        let mut guard = self.active.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(guard.get(stream_id), Some(Slot::Cancelled)) {
            guard.remove(stream_id);
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatRequestMessage {
    pub role: String,
    pub content: String,
}

/// Event payload shared with the frontend (mirrors ipc.ts ChatStreamEvent).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatStreamEvent {
    Chunk { delta: String },
    Done { finish_reason: String },
    Failed { error: AppError },
}

fn event_name(stream_id: &str) -> String {
    format!("chat-stream:{stream_id}")
}

/// Perform the streaming request against llama-server and forward chunks as
/// Tauri events. Terminates with exactly one Done or Failed event.
pub async fn run_stream(
    app: tauri::AppHandle,
    streams: &ChatStreams,
    stream_id: String,
    base_url: String,
    api_key: String,
    messages: Vec<ChatRequestMessage>,
) {
    let flag = streams.register(&stream_id);
    let event = event_name(&stream_id);

    let result = stream_inner(&app, &event, &flag, &base_url, &api_key, messages).await;

    let terminal = match result {
        Ok(finish_reason) => ChatStreamEvent::Done { finish_reason },
        Err(e) => {
            if flag.is_cancelled() {
                ChatStreamEvent::Done {
                    finish_reason: "cancelled".to_string(),
                }
            } else {
                ChatStreamEvent::Failed { error: e }
            }
        }
    };
    let _ = app.emit(&event, terminal);
    streams.unregister(&stream_id);
}

async fn stream_inner(
    app: &tauri::AppHandle,
    event: &str,
    flag: &CancellationFlag,
    base_url: &str,
    api_key: &str,
    messages: Vec<ChatRequestMessage>,
) -> Result<String, AppError> {
    // Stop won before this request existed. Do not open llama-server.
    if flag.is_cancelled() {
        return Err(AppError::new(ErrorCode::GenerationCancelled, None));
    }

    let body = serde_json::json!({
        "messages": messages
            .iter()
            .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
            .collect::<Vec<_>>(),
        "stream": true,
    });

    let client = crate::runtime::loopback_http_client().map_err(|e| {
        AppError::new(
            ErrorCode::GenerationFailed,
            Some(format!("http client: {e}")),
        )
    })?;
    let resp = client
        .post(format!("{base_url}/v1/chat/completions"))
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| AppError::new(ErrorCode::GenerationFailed, Some(format!("request: {e}"))))?;

    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AppError::new(ErrorCode::UnauthorizedLocalRequest, None));
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let code = if text.contains("context") || status.as_u16() == 400 {
            ErrorCode::GenerationFailed
        } else {
            ErrorCode::UnknownRuntimeError
        };
        return Err(AppError::new(code, Some(format!("{status}: {text}"))));
    }

    let mut finish_reason = "stop".to_string();
    let mut buffer = String::new();
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        if flag.is_cancelled() {
            // Dropping the stream closes the connection; llama-server halts
            // the slot on disconnect (verified in the Phase 3 spike).
            return Err(AppError::new(ErrorCode::GenerationCancelled, None));
        }
        let bytes = chunk
            .map_err(|e| AppError::new(ErrorCode::GenerationFailed, Some(format!("stream: {e}"))))?;
        buffer.push_str(&String::from_utf8_lossy(&bytes));

        // Parse complete SSE lines from the buffer.
        while let Some(pos) = buffer.find('\n') {
            let line = buffer[..pos].trim().to_string();
            buffer.drain(..=pos);

            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            if data == "[DONE]" {
                return Ok(finish_reason);
            }
            let Ok(json) = serde_json::from_str::<serde_json::Value>(data) else {
                continue;
            };
            if let Some(choice) = json["choices"].get(0) {
                if let Some(delta) = choice["delta"]["content"].as_str() {
                    if !delta.is_empty() {
                        let _ = app.emit(
                            event,
                            ChatStreamEvent::Chunk {
                                delta: delta.to_string(),
                            },
                        );
                    }
                }
                if let Some(reason) = choice["finish_reason"].as_str() {
                    finish_reason = reason.to_string();
                }
            }
        }
    }

    Ok(finish_reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_before_register_is_observed_when_the_stream_is_registered() {
        let streams = ChatStreams::default();
        // Stop arrived while the frontend was still subscribing. Rust has no
        // active stream yet; registration must still come up cancelled so
        // generation does not start.
        streams.cancel("stream-1");
        let flag = streams.register("stream-1");
        assert!(
            flag.is_cancelled(),
            "Stop before register was dropped, so the proxy would start generation"
        );
    }

    #[test]
    fn cancel_before_register_does_not_cancel_a_different_stream() {
        let streams = ChatStreams::default();
        streams.cancel("stopped");
        let other = streams.register("live");
        assert!(!other.is_cancelled());
    }

    #[test]
    fn cancel_after_register_marks_the_active_stream() {
        let streams = ChatStreams::default();
        let flag = streams.register("live");
        assert!(!flag.is_cancelled());
        streams.cancel("live");
        assert!(flag.is_cancelled());
    }

    #[test]
    fn abandon_removes_a_tombstone_for_a_stream_that_never_starts() {
        let streams = ChatStreams::default();
        streams.cancel("never-started");
        streams.abandon("never-started");
        assert!(streams.active.lock().unwrap().is_empty());

        // The id carries no stale cancellation into a later registration.
        let flag = streams.register("never-started");
        assert!(!flag.is_cancelled());
    }

    #[test]
    fn abandon_does_not_touch_an_active_stream() {
        let streams = ChatStreams::default();
        let flag = streams.register("live");
        streams.cancel("live");
        streams.abandon("live");

        assert!(flag.is_cancelled());
        assert!(matches!(
            streams.active.lock().unwrap().get("live"),
            Some(Slot::Active(_))
        ));
    }

    #[test]
    fn late_cancel_after_unregister_can_be_abandoned() {
        let streams = ChatStreams::default();
        let _flag = streams.register("finished");
        streams.unregister("finished");
        // A cancel that lands after the stream ended would otherwise leave
        // a fresh tombstone behind. Abandoning it restores the empty map.
        streams.cancel("finished");
        streams.abandon("finished");
        assert!(streams.active.lock().unwrap().is_empty());
    }
}
