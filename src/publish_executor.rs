//! Fail-closed execution boundary for broker-approved publication plans.
//!
//! An executor accepts only an `Approved` broker decision paired with a
//! cryptographically verified SO-MCP dispatch receipt. The default adapter
//! is dry-run; command execution is opt-in and executable-path allowlisted.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
};

use async_trait::async_trait;
use thiserror::Error;
use tokio::process::Command;

use crate::{
    sandbox_broker::{validate_relative_path, PublishAction, PublishDecision, PublishPlan},
    so_mcp_authority::VerifiedDispatchReceipt,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionReceipt {
    pub idempotency_key: String,
    pub work_item_id: String,
    pub action: PublishAction,
    pub fencing_token: u64,
    pub dry_run: bool,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PublishExecutorError {
    #[error("publication decision is not Approved")]
    NotApproved,
    #[error("dispatch receipt does not bind the approved plan")]
    ReceiptBindingMismatch,
    #[error("dispatch receipt is expired or not committed")]
    DispatchExpired,
    #[error("approved plan contains an invalid repository path")]
    InvalidPath,
    #[error("command executable is not on the allowlist")]
    ExecutableNotAllowed,
    #[error("command execution failed: {0}")]
    CommandFailed(String),
}

fn validate_plan<'a>(
    decision: &'a PublishDecision,
    receipt: &'a VerifiedDispatchReceipt,
    now: i64,
) -> Result<&'a PublishPlan, PublishExecutorError> {
    let plan = match decision {
        PublishDecision::Approved(plan) => plan,
        PublishDecision::Rejected(_) => return Err(PublishExecutorError::NotApproved),
    };
    let claims = receipt.claims();
    if claims.work_item_id != plan.work_item_id
        || claims.fencing_token != plan.fencing_token
        || claims.base_sha != plan.expected_base_sha
        || claims.head_sha != plan.expected_head_sha
        || claims.publication_status != "DISPATCH_STARTED"
        || claims.reservation_state != "DISPATCH_STARTED"
        || claims.dispatch_started_at.is_none()
        || claims.operation_id.is_empty()
        || plan.idempotency_key.is_empty()
        || plan.work_item_id.is_empty()
        || plan.expected_base_sha.is_empty()
        || plan.expected_head_sha.is_empty()
        || plan.fencing_token == 0
    {
        return Err(PublishExecutorError::ReceiptBindingMismatch);
    }
    if claims.expires_at <= now || receipt.verified_at() > now {
        return Err(PublishExecutorError::DispatchExpired);
    }
    if plan
        .changed_paths
        .iter()
        .any(|path| validate_relative_path(path).is_err())
    {
        return Err(PublishExecutorError::InvalidPath);
    }
    Ok(plan)
}

#[async_trait]
pub trait PublishExecutor: Send + Sync {
    async fn execute(
        &self,
        decision: &PublishDecision,
        dispatch: &VerifiedDispatchReceipt,
        now: i64,
    ) -> Result<ExecutionReceipt, PublishExecutorError>;
}

/// Safe default: validates all bindings and reports the intended operation,
/// but never invokes a process or performs a remote side effect.
#[derive(Debug, Default, Clone, Copy)]
pub struct DryRunPublishExecutor;

#[async_trait]
impl PublishExecutor for DryRunPublishExecutor {
    async fn execute(
        &self,
        decision: &PublishDecision,
        dispatch: &VerifiedDispatchReceipt,
        now: i64,
    ) -> Result<ExecutionReceipt, PublishExecutorError> {
        let plan = validate_plan(decision, dispatch, now)?;
        Ok(ExecutionReceipt {
            idempotency_key: plan.idempotency_key.clone(),
            work_item_id: plan.work_item_id.clone(),
            action: plan.action,
            fencing_token: plan.fencing_token,
            dry_run: true,
            exit_code: None,
        })
    }
}

/// Deterministic mock adapter for integration tests. It still enforces the
/// production receipt and path checks before returning its configured result.
#[derive(Debug, Clone)]
pub struct MockPublishExecutor {
    pub exit_code: i32,
}

#[async_trait]
impl PublishExecutor for MockPublishExecutor {
    async fn execute(
        &self,
        decision: &PublishDecision,
        dispatch: &VerifiedDispatchReceipt,
        now: i64,
    ) -> Result<ExecutionReceipt, PublishExecutorError> {
        let plan = validate_plan(decision, dispatch, now)?;
        Ok(ExecutionReceipt {
            idempotency_key: plan.idempotency_key.clone(),
            work_item_id: plan.work_item_id.clone(),
            action: plan.action,
            fencing_token: plan.fencing_token,
            dry_run: false,
            exit_code: Some(self.exit_code),
        })
    }
}

/// Explicit command adapter. The executable must canonicalize to one of the
/// configured allowlisted paths; arguments are passed without a shell.
#[derive(Debug, Clone)]
pub struct AllowlistedCommandExecutor {
    executable: PathBuf,
    allowed_executables: HashSet<PathBuf>,
}

impl AllowlistedCommandExecutor {
    pub fn new(executable: impl Into<PathBuf>, allowed: &[PathBuf]) -> Self {
        Self {
            executable: executable.into(),
            allowed_executables: allowed.iter().cloned().collect(),
        }
    }

    fn allowed_executable(&self) -> Result<PathBuf, PublishExecutorError> {
        let executable = self
            .executable
            .canonicalize()
            .map_err(|_| PublishExecutorError::ExecutableNotAllowed)?;
        let allowed = self.allowed_executables.iter().any(|candidate| {
            candidate
                .canonicalize()
                .is_ok_and(|path| path == executable)
        });
        if !allowed || !Path::new(&executable).is_file() {
            return Err(PublishExecutorError::ExecutableNotAllowed);
        }
        Ok(executable)
    }
}

#[async_trait]
impl PublishExecutor for AllowlistedCommandExecutor {
    async fn execute(
        &self,
        decision: &PublishDecision,
        dispatch: &VerifiedDispatchReceipt,
        now: i64,
    ) -> Result<ExecutionReceipt, PublishExecutorError> {
        let plan = validate_plan(decision, dispatch, now)?;
        let executable = self.allowed_executable()?;
        let output = Command::new(executable)
            .arg("publish")
            .arg(match plan.action {
                PublishAction::Push => "push",
                PublishAction::UpdatePullRequest => "update-pull-request",
                PublishAction::Merge => "merge",
            })
            .arg("--idempotency-key")
            .arg(&plan.idempotency_key)
            .arg("--work-item")
            .arg(&plan.work_item_id)
            .arg("--base-sha")
            .arg(&plan.expected_base_sha)
            .arg("--head-sha")
            .arg(&plan.expected_head_sha)
            .arg("--fencing-token")
            .arg(plan.fencing_token.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|error| PublishExecutorError::CommandFailed(error.to_string()))?;
        if !output.status.success() {
            return Err(PublishExecutorError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Ok(ExecutionReceipt {
            idempotency_key: plan.idempotency_key.clone(),
            work_item_id: plan.work_item_id.clone(),
            action: plan.action,
            fencing_token: plan.fencing_token,
            dry_run: false,
            exit_code: output.status.code(),
        })
    }
}
