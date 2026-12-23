//! In-memory provider doubles for host tests.
//!
//! A [`MockProvider`] records every call the runtime makes and plays back a queued
//! [`MockTurnScript`] instead of driving a real agent process. Scripts can hold a turn at its
//! start, wait for an approval decision, wait for cancellation or fail on demand, which lets a
//! test observe the runtime's state transitions without a subprocess.

use crate::sync::MutexRecovery;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{ApprovalDecision, BackgroundTaskSummary};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use tokio::sync::{Notify, mpsc};

use crate::ports::{
    AdapterError, LightweightRequest, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry,
    ProviderSessionCleanup, SteerAck, SteerInput, TurnContext, TurnHandle, UserInputAnswers,
};

/// Answer every normal mock completion streams, keeping the double a valid provider.
///
/// Kept below `handoff::derive_title`'s four-character floor so the filler answer can never become
/// a thread title: a test that asserts derivation supplies its own scripted reply.
const DEFAULT_MOCK_ANSWER: &str = "ok";

/// A scripted turn played back by [`MockProvider`].
///
/// The default script starts, streams one short answer and completes, which is what most dispatch
/// tests need; every other behaviour is opt-in through a field. [`MockTurnScript::no_answer`]
/// models a provider that reports a completion without streaming any text.
#[derive(Clone, Debug, Default)]
pub struct MockTurnScript {
    /// Hold the turn before it reports `TurnStarted` until [`MockProvider::release_start`].
    pub gate_start: bool,
    /// Keep `start_turn` open for this long, so concurrent dispatches can be observed.
    pub start_delay: Option<Duration>,
    /// Block inside `start_turn` itself until [`MockProvider::release_start_call`].
    ///
    /// This models a provider CLI that needs time to open its session, so a concurrent persisted
    /// cancel can commit while no supervised run exists yet.
    pub block_start_call: bool,
    /// Events streamed in order after the turn reports that it started.
    pub events: Vec<NormalizedAgentEvent>,
    /// Delay inserted before every scripted event after the first.
    ///
    /// The runtime timestamps a tool from its own processing clock, so a test that needs a
    /// long-running tool can space a start and its completion without a provider-specific clock.
    pub inter_event_delay: Option<Duration>,
    /// Wait for one approval decision per emitted approval request before completing.
    pub await_approval: bool,
    /// Wait for cancellation and never complete on its own.
    pub hold_until_cancel: bool,
    /// Fail the turn with this error code and message instead of completing.
    pub fail: Option<(String, String)>,
    /// Hold the scripted cancellation teardown until [`MockProvider::release_cancel`].
    pub gate_cancel: bool,
    /// Complete successfully without streaming any answer text.
    ///
    /// The host persists a completion that streamed no answer as `failed` / `empty_response`, so
    /// only a script that deliberately models that provider defect sets this.
    pub no_answer: bool,
}

#[derive(Default)]
struct MockState {
    scripts: VecDeque<MockTurnScript>,
    contexts: Vec<TurnContext>,
    steers: Vec<SteerInput>,
    decisions: Vec<ApprovalDecision>,
    approvals_per_turn: HashMap<String, usize>,
    cancelled: HashSet<String>,
    closed_sessions: Vec<String>,
    forked_sessions: Vec<String>,
    session_cleanups: Vec<(std::path::PathBuf, String)>,
    session_cleanup_outcome: Option<ProviderSessionCleanup>,
    background_task_cancels: Vec<String>,
    rewinds: Vec<(String, u64)>,
    lightweights: VecDeque<Result<String, String>>,
    lightweight_requests: Vec<LightweightRequest>,
    lightweight_delay: Option<Duration>,
    starts: usize,
    cancels: usize,
    /// `start_turn` calls currently inside the provider.
    active_starts: usize,
    /// Highest number of `start_turn` calls that were ever inside the provider together.
    max_concurrent_starts: usize,
}

struct MockShared {
    state: Mutex<MockState>,
    start_gate: Notify,
    start_call_gate: Notify,
    cancel_notify: Notify,
    approval_notify: Notify,
    cancel_gate: Notify,
    gate_open: AtomicBool,
    start_call_gate_open: AtomicBool,
    cancel_gate_open: AtomicBool,
    can_cancel_background_tasks: AtomicBool,
    fail_background_task_cancel: AtomicBool,
}

/// A provider adapter that records calls and plays queued scripts.
pub struct MockProvider {
    provider_id: &'static str,
    capabilities: ProviderCapabilities,
    shared: Arc<MockShared>,
}

impl MockProvider {
    /// Create a provider with a fixed id and capability set.
    pub fn new(provider_id: &'static str, capabilities: ProviderCapabilities) -> Self {
        Self {
            provider_id,
            capabilities,
            shared: Arc::new(MockShared {
                state: Mutex::new(MockState::default()),
                start_gate: Notify::new(),
                start_call_gate: Notify::new(),
                cancel_notify: Notify::new(),
                approval_notify: Notify::new(),
                cancel_gate: Notify::new(),
                gate_open: AtomicBool::new(false),
                start_call_gate_open: AtomicBool::new(false),
                cancel_gate_open: AtomicBool::new(false),
                can_cancel_background_tasks: AtomicBool::new(false),
                fail_background_task_cancel: AtomicBool::new(false),
            }),
        }
    }

    /// Queue the script for the next started turn; an unqueued turn completes immediately.
    pub fn queue_turn(&self, script: MockTurnScript) {
        lock(&self.shared.state).scripts.push_back(script);
    }

    /// Release every turn currently waiting at its start gate.
    ///
    /// The gate also stays open, so later turns of the same provider start without waiting.
    pub fn release_start(&self) {
        self.shared.gate_open.store(true, Ordering::SeqCst);
        self.shared.start_gate.notify_waiters();
        self.shared.start_gate.notify_one();
    }

    /// Release every cancellation currently waiting at its cancel gate.
    ///
    /// Like the start gate, the flag stays open so later cancellations do not block.
    pub fn release_cancel(&self) {
        self.shared.cancel_gate_open.store(true, Ordering::SeqCst);
        self.shared.cancel_gate.notify_waiters();
        self.shared.cancel_gate.notify_one();
    }

    /// Release every `start_turn` call blocked by [`MockTurnScript::block_start_call`].
    ///
    /// The flag stays open so later start calls behave normally.
    pub fn release_start_call(&self) {
        self.shared
            .start_call_gate_open
            .store(true, Ordering::SeqCst);
        self.shared.start_call_gate.notify_waiters();
        self.shared.start_call_gate.notify_one();
    }

    /// Number of turns this provider was asked to start.
    pub fn start_calls(&self) -> usize {
        lock(&self.shared.state).starts
    }

    /// Highest number of `start_turn` calls that were inside the provider at the same time.
    pub fn max_concurrent_starts(&self) -> usize {
        lock(&self.shared.state).max_concurrent_starts
    }

    /// Steering inputs received so far.
    pub fn steer_inputs(&self) -> Vec<SteerInput> {
        lock(&self.shared.state).steers.clone()
    }

    /// Number of cancellation requests received.
    pub fn cancel_calls(&self) -> usize {
        lock(&self.shared.state).cancels
    }

    /// Approval decisions received so far, in arrival order.
    pub fn approval_decisions(&self) -> Vec<ApprovalDecision> {
        lock(&self.shared.state).decisions.clone()
    }

    /// Turn contexts received so far, in start order.
    pub fn contexts(&self) -> Vec<TurnContext> {
        lock(&self.shared.state).contexts.clone()
    }

    /// Provider sessions explicitly closed, in arrival order.
    pub fn close_session_calls(&self) -> Vec<String> {
        lock(&self.shared.state).closed_sessions.clone()
    }

    /// Provider sessions forked, in arrival order.
    pub fn fork_calls(&self) -> Vec<String> {
        lock(&self.shared.state).forked_sessions.clone()
    }

    /// Configures the outcome returned by [`ProviderAdapter::delete_session_records`].
    pub fn with_session_cleanup(self, outcome: ProviderSessionCleanup) -> Self {
        self.state().session_cleanup_outcome = Some(outcome);
        self
    }

    /// Session cleanup requests received as `(home, session_id)`, in arrival order.
    pub fn session_cleanup_calls(&self) -> Vec<(std::path::PathBuf, String)> {
        lock(&self.shared.state).session_cleanups.clone()
    }

    /// Rewind requests received as `(session_id, num_turns)`, in arrival order.
    pub fn rewind_calls(&self) -> Vec<(String, u64)> {
        lock(&self.shared.state).rewinds.clone()
    }

    /// Advertise per-task background cancellation from [`ProviderAdapter::can_cancel_background_task`].
    pub fn set_can_cancel_background_tasks(&self, enabled: bool) {
        self.shared
            .can_cancel_background_tasks
            .store(enabled, Ordering::SeqCst);
    }

    /// Make [`ProviderAdapter::cancel_background_task`] fail with a provider error.
    pub fn set_fail_background_task_cancel(&self, fail: bool) {
        self.shared
            .fail_background_task_cancel
            .store(fail, Ordering::SeqCst);
    }

    /// Background task ids this provider was asked to cancel, in arrival order.
    pub fn background_task_cancels(&self) -> Vec<String> {
        lock(&self.shared.state).background_task_cancels.clone()
    }

    /// Queue the answer of the next lightweight text request; an unqueued request is unsupported.
    pub fn queue_lightweight(&self, answer: Result<String, String>) {
        lock(&self.shared.state).lightweights.push_back(answer);
    }

    /// Delay every lightweight text request to model a slow provider model.
    pub fn set_lightweight_delay(&self, delay: Duration) {
        lock(&self.shared.state).lightweight_delay = Some(delay);
    }

    /// Lightweight text requests received so far, in arrival order.
    pub fn lightweight_requests(&self) -> Vec<LightweightRequest> {
        lock(&self.shared.state).lightweight_requests.clone()
    }

    fn state(&self) -> MutexGuard<'_, MockState> {
        lock(&self.shared.state)
    }
}

#[async_trait]
impl ProviderAdapter for MockProvider {
    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities.clone()
    }

    async fn probe_health(&self) -> ProviderHealth {
        ProviderHealth {
            status: ProviderHealthStatus::Ready,
            detail: None,
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(Vec::new())
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let script = {
            let mut state = self.state();
            state.starts += 1;
            state.contexts.push(ctx.clone());
            state.active_starts += 1;
            state.max_concurrent_starts = state.max_concurrent_starts.max(state.active_starts);
            state.scripts.pop_front().unwrap_or_default()
        };
        if let Some(delay) = script.start_delay {
            tokio::time::sleep(delay).await;
        }
        if script.block_start_call {
            while !self.shared.start_call_gate_open.load(Ordering::SeqCst) {
                self.shared.start_call_gate.notified().await;
            }
        }
        let handle = TurnHandle {
            thread_id: ctx.thread_id.clone(),
            turn_id: ctx.turn_id.clone(),
            provider_session_id: Some(format!("mock-session-{}", ctx.turn_id)),
        };
        let shared = self.shared.clone();
        let scripted_handle = handle.clone();
        tokio::spawn(async move {
            play_script(shared, scripted_handle, script, tx).await;
        });
        self.state().active_starts -= 1;
        Ok(handle)
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.state().steers.push(input);
        Ok(SteerAck { accepted: true })
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        {
            let mut state = self.state();
            state.cancels += 1;
            state.cancelled.insert(handle.turn_id.clone());
        }
        self.shared.cancel_notify.notify_waiters();
        self.shared.cancel_notify.notify_one();
        Ok(())
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        _request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        {
            let mut state = self.state();
            state.decisions.push(decision);
            *state
                .approvals_per_turn
                .entry(handle.turn_id.clone())
                .or_default() += 1;
        }
        self.shared.approval_notify.notify_waiters();
        self.shared.approval_notify.notify_one();
        Ok(())
    }

    async fn respond_user_input(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        Ok(())
    }

    fn can_cancel_background_task(&self, _task: &BackgroundTaskSummary) -> bool {
        self.shared
            .can_cancel_background_tasks
            .load(Ordering::SeqCst)
    }

    async fn cancel_background_task(
        &self,
        _handle: &TurnHandle,
        task_id: &str,
    ) -> Result<(), AdapterError> {
        if self
            .shared
            .fail_background_task_cancel
            .load(Ordering::SeqCst)
        {
            return Err(AdapterError::Protocol(
                "mock provider rejected the background task cancel".to_owned(),
            ));
        }
        if !self
            .shared
            .can_cancel_background_tasks
            .load(Ordering::SeqCst)
        {
            return Err(AdapterError::Unsupported(format!(
                "{} does not support cancelling background tasks",
                self.provider_id
            )));
        }
        self.state()
            .background_task_cancels
            .push(task_id.to_owned());
        Ok(())
    }

    async fn fork_session(
        &self,
        session_id: &str,
        _cwd: &std::path::Path,
    ) -> Result<String, AdapterError> {
        let mut state = self.state();
        state.forked_sessions.push(session_id.to_owned());
        Ok(format!("{session_id}-fork"))
    }

    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        let mut state = self.state();
        state.rewinds.push((session_id.to_owned(), num_turns));
        Ok(())
    }

    async fn delete_session_records(
        &self,
        home: &std::path::Path,
        session_id: &str,
    ) -> Result<ProviderSessionCleanup, AdapterError> {
        let mut state = self.state();
        state
            .session_cleanups
            .push((home.to_path_buf(), session_id.to_owned()));
        Ok(state
            .session_cleanup_outcome
            .clone()
            .unwrap_or(ProviderSessionCleanup::Deleted { removed: 1 }))
    }

    async fn generate_lightweight(
        &self,
        request: LightweightRequest,
    ) -> Result<String, AdapterError> {
        let (queued, delay) = {
            let mut state = self.state();
            state.lightweight_requests.push(request);
            (state.lightweights.pop_front(), state.lightweight_delay)
        };
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        match queued {
            Some(Ok(text)) => Ok(text),
            Some(Err(message)) => Err(AdapterError::Internal(message)),
            None => Err(AdapterError::Unsupported(
                "mock provider has no queued lightweight text".to_owned(),
            )),
        }
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        let mut state = self.state();
        state.closed_sessions.push(session_id.to_owned());
        Ok(())
    }
}

/// Plays one queued script against the event channel.
///
/// The turn reports `TurnStarted` only after the start gate opens so the runtime can observe the
/// preparing window; cancellation is checked at every wait point and ends the script without a
/// completion event. A gated cancellation holds that teardown open until the gate is released.
async fn play_script(
    shared: Arc<MockShared>,
    handle: TurnHandle,
    script: MockTurnScript,
    tx: mpsc::Sender<NormalizedAgentEvent>,
) {
    if script.gate_start {
        while !shared.gate_open.load(Ordering::SeqCst) {
            if cancelled(&shared, &handle, &script).await {
                return;
            }
            tokio::select! {
                _ = shared.start_gate.notified() => {}
                _ = shared.cancel_notify.notified() => {}
            }
        }
    }
    if cancelled(&shared, &handle, &script).await {
        return;
    }

    let started = NormalizedAgentEvent::TurnStarted {
        provider_session_id: handle.provider_session_id.clone(),
    };
    if tx.send(started).await.is_err() {
        return;
    }

    let approvals_needed = script
        .events
        .iter()
        .filter(|event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. }))
        .count();
    for (index, event) in script.events.iter().enumerate() {
        if cancelled(&shared, &handle, &script).await {
            return;
        }
        if index > 0
            && let Some(delay) = script.inter_event_delay
        {
            tokio::time::sleep(delay).await;
            if cancelled(&shared, &handle, &script).await {
                return;
            }
        }
        if tx.send(event.clone()).await.is_err() {
            return;
        }
    }

    if let Some((error_code, message)) = script.fail.clone() {
        let _ = tx
            .send(NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            })
            .await;
        return;
    }

    if script.await_approval {
        loop {
            if cancelled(&shared, &handle, &script).await {
                return;
            }
            let resolved = lock(&shared.state)
                .approvals_per_turn
                .get(&handle.turn_id)
                .copied()
                .unwrap_or(0);
            if resolved >= approvals_needed {
                break;
            }
            tokio::select! {
                _ = shared.approval_notify.notified() => {}
                _ = shared.cancel_notify.notified() => {}
            }
        }
    }

    if script.hold_until_cancel {
        loop {
            if cancelled(&shared, &handle, &script).await {
                return;
            }
            shared.cancel_notify.notified().await;
        }
    }

    // A normal provider answers: stream one short delta so the turn is a real completion. A script
    // that models a provider which reports completion with no answer opts out with `no_answer`.
    let streams_text = script
        .events
        .iter()
        .any(|event| matches!(event, NormalizedAgentEvent::TextDelta { .. }));
    if !script.no_answer && !streams_text {
        let _ = tx
            .send(NormalizedAgentEvent::TextDelta {
                text: DEFAULT_MOCK_ANSWER.to_owned(),
                segment_id: None,
            })
            .await;
    }

    let _ = tx
        .send(NormalizedAgentEvent::TurnCompleted { usage: None })
        .await;
}

/// Whether the script was cancelled, holding a gated teardown open until it is released.
async fn cancelled(shared: &MockShared, handle: &TurnHandle, script: &MockTurnScript) -> bool {
    if !is_cancelled(shared, &handle.turn_id) {
        return false;
    }
    if script.gate_cancel {
        loop {
            let notified = shared.cancel_gate.notified();
            if shared.cancel_gate_open.load(Ordering::SeqCst) {
                break;
            }
            notified.await;
        }
    }
    true
}

fn is_cancelled(shared: &MockShared, turn_id: &str) -> bool {
    lock(&shared.state).cancelled.contains(turn_id)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_or_recover()
}

/// A registry over a fixed set of [`MockProvider`]s.
pub struct MockRegistry {
    providers: Vec<Arc<MockProvider>>,
    by_id: HashMap<String, Arc<MockProvider>>,
}

impl MockRegistry {
    /// Build a registry from already constructed providers.
    pub fn new(providers: Vec<Arc<MockProvider>>) -> Self {
        let by_id = providers
            .iter()
            .map(|provider| (provider.provider_id.to_owned(), provider.clone()))
            .collect();
        Self { providers, by_id }
    }
}

impl ProviderRegistry for MockRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.by_id
            .get(provider_id)
            .map(|provider| provider.clone() as Arc<dyn ProviderAdapter>)
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        self.providers
            .iter()
            .map(|provider| ProviderSummary {
                provider_id: provider.provider_id.to_owned(),
                display_name: provider.provider_id.to_owned(),
                version: None,
                health: ProviderHealth {
                    status: ProviderHealthStatus::Ready,
                    detail: None,
                },
                capabilities: provider.capabilities.clone(),
                models: Vec::new(),
                catalog_is_authoritative: true,
            })
            .collect()
    }
}
