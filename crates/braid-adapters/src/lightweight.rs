//! Shared implementation of `ProviderAdapter::generate_lightweight` through a short real turn.
//!
//! Every built-in adapter already knows how to start, stream and cancel one turn, so lightweight
//! text generation reuses that path with no tools allowed to run and a bounded budget instead of
//! maintaining a second protocol implementation per provider. Any tool approval request is denied
//! immediately: a naming request only needs the model's text answer.

use std::sync::atomic::{AtomicU64, Ordering};

use braid_core::ports::{
    AdapterError, LightweightRequest, NormalizedAgentEvent, ProviderAdapter, TurnContext,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalOutcome, InteractionMode, PermissionMode, UserMessage,
};

static NEXT_LIGHTWEIGHT_ID: AtomicU64 = AtomicU64::new(1);

/// Run one bounded, tool-free turn and return its streamed assistant text.
pub(crate) async fn generate_via_turn(
    adapter: &dyn ProviderAdapter,
    request: LightweightRequest,
) -> Result<String, AdapterError> {
    let deadline = tokio::time::Instant::now() + request.timeout;
    let id = NEXT_LIGHTWEIGHT_ID.fetch_add(1, Ordering::Relaxed);
    let model = request
        .model
        .clone()
        .or_else(|| adapter.placeholder_model_id().map(str::to_owned))
        .unwrap_or_else(|| "default".to_owned());
    let context = TurnContext {
        thread_id: format!("braid-lightweight-{id}"),
        turn_id: format!("braid-lightweight-turn-{id}"),
        provider_session_id: None,
        user_message: UserMessage {
            text: request.prompt,
            attachments: Vec::new(),
        },
        model,
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        resolved_attachments: Vec::new(),
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: true,
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let handle = match tokio::time::timeout_at(deadline, adapter.start_turn(context, tx)).await {
        Ok(Ok(handle)) => handle,
        Ok(Err(error)) => return Err(error),
        Err(_) => {
            return Err(AdapterError::Internal(
                "lightweight generation timed out".to_owned(),
            ));
        }
    };
    let mut session_id = handle.provider_session_id.clone();
    let mut text = String::new();
    let outcome = loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Err(_) => {
                break Err(AdapterError::Internal(
                    "lightweight generation timed out".to_owned(),
                ));
            }
            Ok(None) => {
                break Err(AdapterError::Internal(
                    "lightweight generation ended without completing".to_owned(),
                ));
            }
            Ok(Some(event)) => match event {
                NormalizedAgentEvent::TurnStarted {
                    provider_session_id,
                } => {
                    if provider_session_id.is_some() {
                        session_id = provider_session_id;
                    }
                }
                NormalizedAgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                NormalizedAgentEvent::ApprovalRequested { request_id, .. } => {
                    let decision = ApprovalDecision {
                        outcome: ApprovalOutcome::Denied,
                        modified_input: None,
                        answer: None,
                        answers: None,
                        answers_grouped: None,
                    };
                    let _ = adapter
                        .respond_approval(&handle, &request_id, decision)
                        .await;
                }
                NormalizedAgentEvent::TurnCompleted { .. } => break Ok(()),
                NormalizedAgentEvent::TurnFailed { message, .. } => {
                    break Err(AdapterError::Internal(message));
                }
                NormalizedAgentEvent::AuthRequired { message } => {
                    break Err(AdapterError::AuthRequired(message));
                }
                _ => {}
            },
        }
    };
    if let Some(session_id) = session_id.as_deref() {
        let _ = adapter.close_session(session_id).await;
    } else {
        let _ = adapter.cancel(&handle).await;
    }
    outcome?;
    let text = text.trim();
    if text.is_empty() {
        return Err(AdapterError::Internal(
            "lightweight generation returned no text".to_owned(),
        ));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use braid_core::ports::{
        LightweightKind, ProviderSessionCleanup, SteerAck, SteerInput, TurnHandle, UserInputAnswers,
    };
    use braid_protocol::domain::{ApprovalKind, ApprovalRequest};
    use braid_protocol::host::{
        ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    };
    use std::time::Duration;

    struct FakeAdapter {
        events: Mutex<Option<Vec<NormalizedAgentEvent>>>,
        closed: Mutex<Vec<String>>,
        denied: AtomicBool,
        seen: Mutex<Vec<TurnContext>>,
    }

    #[async_trait]
    impl ProviderAdapter for FakeAdapter {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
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
            tx: tokio::sync::mpsc::Sender<NormalizedAgentEvent>,
        ) -> Result<TurnHandle, AdapterError> {
            self.seen.lock().unwrap().push(ctx);
            let handle = TurnHandle {
                thread_id: "thread".to_owned(),
                turn_id: "turn".to_owned(),
                provider_session_id: Some("session-1".to_owned()),
            };
            let events = self.events.lock().unwrap().take().unwrap_or_default();
            let completes = events
                .iter()
                .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }));
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
                if !completes {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
            Ok(handle)
        }
        async fn steer_turn(
            &self,
            _handle: &TurnHandle,
            _input: SteerInput,
        ) -> Result<SteerAck, AdapterError> {
            Ok(SteerAck { accepted: false })
        }
        async fn cancel(&self, _handle: &TurnHandle) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn respond_approval(
            &self,
            _handle: &TurnHandle,
            _request_id: &str,
            decision: ApprovalDecision,
        ) -> Result<(), AdapterError> {
            if decision.outcome == ApprovalOutcome::Denied {
                self.denied.store(true, AtomicOrdering::SeqCst);
            }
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
        async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
            self.closed.lock().unwrap().push(session_id.to_owned());
            Ok(())
        }
        async fn delete_session_records(
            &self,
            _home: &std::path::Path,
            _session_id: &str,
        ) -> Result<ProviderSessionCleanup, AdapterError> {
            Ok(ProviderSessionCleanup::Unsupported)
        }
    }

    fn request(timeout: Duration) -> LightweightRequest {
        LightweightRequest {
            kind: LightweightKind::BranchName,
            prompt: "name it".to_owned(),
            model: None,
            timeout,
        }
    }

    #[tokio::test]
    async fn collects_text_denies_approvals_and_closes_the_session() {
        let adapter = Arc::new(FakeAdapter {
            events: Mutex::new(Some(vec![
                NormalizedAgentEvent::TextDelta {
                    text: "fix/".to_owned(),
                    segment_id: None,
                },
                NormalizedAgentEvent::ApprovalRequested {
                    request_id: "approval-1".to_owned(),
                    kind: ApprovalKind::ToolApproval,
                    request: ApprovalRequest {
                        tool_name: Some("bash".to_owned()),
                        command: None,
                        payload: serde_json::Value::Null,
                    },
                },
                NormalizedAgentEvent::TextDelta {
                    text: "login-bug".to_owned(),
                    segment_id: None,
                },
                NormalizedAgentEvent::TurnCompleted { usage: None },
            ])),
            closed: Mutex::new(Vec::new()),
            denied: AtomicBool::new(false),
            seen: Mutex::new(Vec::new()),
        });
        let text = generate_via_turn(adapter.as_ref(), request(Duration::from_secs(5)))
            .await
            .expect("lightweight text");
        assert_eq!(text, "fix/login-bug");
        assert!(adapter.denied.load(AtomicOrdering::SeqCst));
        assert_eq!(adapter.closed.lock().unwrap().as_slice(), ["session-1"]);
    }

    #[tokio::test]
    async fn reports_timeout_without_waiting_for_the_caller() {
        let adapter = Arc::new(FakeAdapter {
            events: Mutex::new(Some(vec![NormalizedAgentEvent::TextDelta {
                text: "partial".to_owned(),
                segment_id: None,
            }])),
            closed: Mutex::new(Vec::new()),
            denied: AtomicBool::new(false),
            seen: Mutex::new(Vec::new()),
        });
        let error = generate_via_turn(adapter.as_ref(), request(Duration::from_millis(30)))
            .await
            .expect_err("timeout");
        assert!(error.to_string().contains("timed out"));
        assert_eq!(adapter.closed.lock().unwrap().as_slice(), ["session-1"]);
    }

    #[tokio::test]
    async fn marks_the_turn_as_lightweight_for_a_synthetic_thread() {
        let adapter = Arc::new(FakeAdapter {
            events: Mutex::new(Some(vec![
                NormalizedAgentEvent::TextDelta {
                    text: "feature/".to_owned(),
                    segment_id: None,
                },
                NormalizedAgentEvent::TurnCompleted { usage: None },
            ])),
            closed: Mutex::new(Vec::new()),
            denied: AtomicBool::new(false),
            seen: Mutex::new(Vec::new()),
        });
        let text = generate_via_turn(adapter.as_ref(), request(Duration::from_secs(5)))
            .await
            .expect("lightweight text");
        assert_eq!(text, "feature/");
        let seen = adapter.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].lightweight, "lightweight turns must be marked");
        assert!(
            seen[0].thread_id.starts_with("braid-lightweight-"),
            "lightweight thread must remain synthetic: {}",
            seen[0].thread_id
        );
    }
}
