//! Orchestrator command planners for the built-in SSH agent settings and approvals.

use super::*;
use braid_protocol::domain::SshKeyPolicy;

fn unavailable() -> Outcome {
    Outcome::rejected_with(
        "",
        ErrorCode::Unsupported,
        "the built-in SSH agent is unavailable on this host",
    )
}

fn ssh_error_outcome(error: CoreError) -> Outcome {
    match error {
        CoreError::InvalidInput(message) => {
            Outcome::rejected_with("", ErrorCode::ValidationFailed, message)
        }
        CoreError::NotFound => {
            Outcome::rejected_with("", ErrorCode::NotFound, "ssh agent resource not found")
        }
        CoreError::InvalidState(message) if message.starts_with("conflict:") => {
            Outcome::rejected_with("", ErrorCode::Conflict, message)
        }
        CoreError::InvalidState(message) => {
            Outcome::rejected_with("", ErrorCode::InvalidState, message)
        }
        CoreError::Unauthorized(message) => {
            Outcome::rejected_with("", ErrorCode::Forbidden, message)
        }
        CoreError::Storage(error) => {
            Outcome::rejected_with("", ErrorCode::Internal, error.to_string())
        }
        other => Outcome::rejected_with("", ErrorCode::Internal, other.to_string()),
    }
}

impl Actor {
    async fn ssh_state_outcome(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<Outcome, CoreError> {
        let state = crate::ssh_agent::load_state(transaction).await?;
        let mut outcome = Outcome::accepted(String::new());
        outcome.data = serde_json::to_value(&state)?;
        Ok(outcome)
    }

    pub(super) async fn plan_ssh_agent_state_get(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        self.ssh_state_outcome(transaction).await
    }

    pub(super) async fn plan_ssh_agent_settings_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        enabled: bool,
        expected_revision: u64,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        match crate::ssh_agent::update_settings(transaction, enabled, expected_revision, now).await
        {
            Ok(_) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_key_generate(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        label: &str,
        comment: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(hub) = self.ssh_agent.clone() else {
            return Ok(unavailable());
        };
        match crate::ssh_agent::generate_key(
            transaction,
            hub.secrets().as_ref(),
            label,
            comment,
            now,
        )
        .await
        {
            Ok(_) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_key_import(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        label: &str,
        private_key: &str,
        passphrase: Option<&str>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(hub) = self.ssh_agent.clone() else {
            return Ok(unavailable());
        };
        match crate::ssh_agent::import_key(
            transaction,
            hub.secrets().as_ref(),
            label,
            private_key,
            passphrase,
            now,
        )
        .await
        {
            Ok(_) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_key_update(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        key_id: &str,
        label: Option<&str>,
        policy: Option<SshKeyPolicy>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        if label.is_none() && policy.is_none() {
            return Ok(Outcome::rejected_with(
                "",
                ErrorCode::ValidationFailed,
                "ssh_key_update needs label or policy",
            ));
        }
        match crate::ssh_agent::update_key(transaction, key_id, label, policy, now).await {
            Ok(_) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_key_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        key_id: &str,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        match crate::ssh_agent::delete_key(transaction, key_id).await {
            Ok(()) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_known_host_upsert(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        host: &str,
        public_key: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        match crate::ssh_agent::upsert_known_host(transaction, host, public_key, now).await {
            Ok(_) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_known_host_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        fingerprint: &str,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        match crate::ssh_agent::delete_known_host(transaction, fingerprint).await {
            Ok(()) => self.ssh_state_outcome(transaction).await,
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }

    pub(super) async fn plan_ssh_sign_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        request_id: &str,
        decision: SshSignDecision,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if self.ssh_agent.is_none() {
            return Ok(unavailable());
        }
        match crate::ssh_agent::resolve_sign_request(transaction, request_id, decision, now).await {
            Ok(_request) => {
                let mut outcome = self.ssh_state_outcome(transaction).await?;
                outcome.host_events.push(ServerEvent::SshSignResolved {
                    request_id: request_id.to_owned(),
                    decision,
                });
                outcome
                    .sign_resolutions
                    .push((request_id.to_owned(), decision));
                Ok(outcome)
            }
            Err(error) => Ok(ssh_error_outcome(error)),
        }
    }
}
