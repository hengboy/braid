//! Thin asynchronous Chromium DevTools Protocol client.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::cdp::transport::{CdpError, CdpRequest, CdpResponse, CdpTransport};
use crate::error::{BrowserError, BrowserResult};

/// Default per-command timeout, covering heavy CDP calls such as snapshots and screenshots.
const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// Event broadcast capacity; lagging receivers skip stale events instead of stalling the reader.
const EVENT_CHANNEL_CAPACITY: usize = 512;

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>>>;

/// Multiplexes concurrent CDP commands and event broadcasts over one [`CdpTransport`].
///
/// A single background reader task drains frames from the transport, resolves the matching
/// in-flight command by id, and broadcasts unsolicited events to every subscriber. Commands can be
/// dispatched concurrently from any number of tasks without sharing a mutable client lock.
pub struct CdpClient<T: CdpTransport> {
    transport: Arc<T>,
    next_id: AtomicU64,
    pending: PendingMap,
    events: broadcast::Sender<CdpResponse>,
    started: AtomicBool,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    command_timeout_ms: AtomicU64,
}

impl<T: CdpTransport> CdpClient<T> {
    /// Wrap an already connected transport.
    pub fn new(transport: Arc<T>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            transport,
            next_id: AtomicU64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
            events,
            started: AtomicBool::new(false),
            reader_task: Mutex::new(None),
            command_timeout_ms: AtomicU64::new(DEFAULT_COMMAND_TIMEOUT_MS),
        }
    }

    /// Borrow the underlying transport.
    pub fn transport(&self) -> &Arc<T> {
        &self.transport
    }

    /// Parse a raw frame into a [`CdpResponse`].
    pub fn decode_response(payload: &[u8]) -> BrowserResult<CdpResponse> {
        Ok(serde_json::from_slice(payload)?)
    }
}

impl<T: CdpTransport + 'static> CdpClient<T> {
    /// Subscribe to unsolicited CDP events. Each call returns an independent receiver.
    pub fn subscribe_events(&self) -> broadcast::Receiver<CdpResponse> {
        self.events.subscribe()
    }

    /// Override the per-command response timeout in milliseconds.
    pub fn set_command_timeout_ms(&self, timeout_ms: u64) {
        self.command_timeout_ms
            .store(timeout_ms.max(1), Ordering::Release);
    }

    /// Send one CDP command and return its result value.
    pub async fn send_command(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> BrowserResult<Value> {
        self.send_command_inner(method, params, session_id, None)
            .await
    }

    /// Send one CDP command with an explicit per-call timeout.
    pub async fn send_command_with_timeout(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> BrowserResult<Value> {
        self.send_command_inner(method, params, session_id, Some(timeout))
            .await
    }

    async fn send_command_inner(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> BrowserResult<Value> {
        self.ensure_reader_started();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = CdpRequest {
            id,
            method: method.to_owned(),
            params: if params.is_null() { json!({}) } else { params },
            session_id: session_id.map(str::to_owned),
        };
        let payload = serde_json::to_vec(&request)?;
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self.lock_pending();
            pending.insert(id, sender);
        }
        if let Err(error) = self.transport.send_frame(&payload).await {
            let mut pending = self.lock_pending();
            pending.remove(&id);
            return Err(error);
        }
        let wait = timeout.unwrap_or_else(|| {
            Duration::from_millis(self.command_timeout_ms.load(Ordering::Acquire).max(1))
        });
        match tokio::time::timeout(wait, receiver).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(cdp_error_to_browser(method, error)),
            Ok(Err(_)) => Err(BrowserError::Cdp(format!(
                "CDP connection closed before `{method}` responded"
            ))),
            Err(_) => {
                let mut pending = self.lock_pending();
                pending.remove(&id);
                Err(BrowserError::Cdp(format!(
                    "CDP command `{method}` timed out after {}ms",
                    wait.as_millis()
                )))
            }
        }
    }

    /// Wait for the next unsolicited event whose method equals `method` and satisfies `predicate`.
    pub async fn wait_for_event<F>(
        &self,
        method: &str,
        timeout: Duration,
        predicate: F,
    ) -> BrowserResult<CdpResponse>
    where
        F: FnMut(&CdpResponse) -> bool,
    {
        let mut receiver = self.subscribe_events();
        Self::wait_for_event_on(&mut receiver, method, timeout, predicate).await
    }

    /// Wait for a matching event on an already subscribed receiver, avoiding missed fast events.
    pub async fn wait_for_event_on<F>(
        receiver: &mut broadcast::Receiver<CdpResponse>,
        method: &str,
        timeout: Duration,
        mut predicate: F,
    ) -> BrowserResult<CdpResponse>
    where
        F: FnMut(&CdpResponse) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, receiver.recv()).await {
                Ok(Ok(event)) => {
                    if event.method.as_deref() == Some(method) && predicate(&event) {
                        return Ok(event);
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(BrowserError::Cdp("CDP event stream closed".to_owned()));
                }
                Err(_) => {
                    return Err(BrowserError::Cdp(format!(
                        "timed out waiting for CDP event `{method}`"
                    )));
                }
            }
        }
    }

    /// Query the browser version through `Browser.getVersion`.
    pub async fn browser_version(&self) -> BrowserResult<Value> {
        self.send_command("Browser.getVersion", json!({}), None)
            .await
    }

    /// Create a new tab target and return its target id.
    pub async fn create_target(&self, url: &str) -> BrowserResult<String> {
        let result = self
            .send_command("Target.createTarget", json!({ "url": url }), None)
            .await?;
        result
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| BrowserError::Cdp("Target.createTarget returned no targetId".to_owned()))
    }

    /// Close the underlying transport.
    pub async fn close(&self) -> BrowserResult<()> {
        let close_result = self.transport.close().await;
        self.fail_pending("CDP connection closed");
        if let Some(task) = self
            .reader_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        self.started.store(false, Ordering::Release);
        close_result
    }

    fn ensure_reader_started(&self) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.started.store(false, Ordering::Release);
            return;
        };
        let transport = Arc::clone(&self.transport);
        let pending = Arc::clone(&self.pending);
        let events = self.events.clone();
        let task = handle.spawn(async move {
            reader_loop(transport, pending, events).await;
        });
        *self
            .reader_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    fn lock_pending(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fail_pending(&self, message: &str) {
        let drained: Vec<_> = {
            let mut pending = self.lock_pending();
            pending.drain().map(|(_, sender)| sender).collect()
        };
        for sender in drained {
            let _ = sender.send(Err(CdpError {
                code: -32000,
                message: message.to_owned(),
                data: None,
            }));
        }
    }
}

async fn reader_loop<T: CdpTransport + 'static>(
    transport: Arc<T>,
    pending: PendingMap,
    events: broadcast::Sender<CdpResponse>,
) {
    let mut buffer = Vec::with_capacity(16 * 1024);
    loop {
        match transport.recv_frame_into(&mut buffer).await {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                tracing::debug!(%error, "CDP transport reader stopped");
                break;
            }
        }
        let response: CdpResponse = match serde_json::from_slice(&buffer) {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(%error, "ignoring malformed CDP frame");
                continue;
            }
        };
        if let Some(id) = response.id {
            let sender = {
                let mut pending = pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                pending.remove(&id)
            };
            if let Some(sender) = sender {
                let outcome = match response.error {
                    Some(error) => Err(error),
                    None => Ok(response.result.unwrap_or(Value::Null)),
                };
                let _ = sender.send(outcome);
            }
        } else if response.method.is_some() {
            let _ = events.send(response);
        }
    }
    let drained: Vec<_> = {
        let mut pending = pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.drain().map(|(_, sender)| sender).collect()
    };
    for sender in drained {
        let _ = sender.send(Err(CdpError {
            code: -32000,
            message: "CDP transport closed".to_owned(),
            data: None,
        }));
    }
}

fn cdp_error_to_browser(method: &str, error: CdpError) -> BrowserError {
    match error.data {
        Some(data) => BrowserError::Cdp(format!(
            "{method} failed ({}): {} [{data}]",
            error.code, error.message
        )),
        None => BrowserError::Cdp(format!(
            "{method} failed ({}): {}",
            error.code, error.message
        )),
    }
}
