//! Fenced sandbox publication planning.
//!
//! The synchronous ports below remain in-memory compatibility adapters.
//! Durable authorization is implemented independently by BrokerStore.
//! No function in this module performs publication.

use crate::loop_driver::ProcessingState;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PublishAction {
    Push,
    UpdatePullRequest,
    Merge,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FencingToken {
    pub work_item_id: String,
    pub worker_id: String,
    pub value: u64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublishRequest {
    pub idempotency_key: String,
    pub work_item_id: String,
    pub worker_id: String,
    pub fencing_token: u64,
    pub expected_state_version: u64,
    pub action: PublishAction,
    pub base_sha: String,
    pub head_sha: String,
    pub work_item_state: ProcessingState,
    pub prompt_digest: String,
    pub owner_approved: bool,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthoritySnapshot {
    pub storage_available: bool,
    pub work_item_id: String,
    pub state_version: u64,
    pub current_worker_id: String,
    pub current_fencing_token: u64,
    pub lease_expires_at: i64,
    pub work_item_state: ProcessingState,
    pub base_sha: String,
    pub head_sha: String,
    pub prompt_digest: String,
    pub owner_approved: bool,
    pub allowed_paths: Vec<String>,
    pub allowed_actions: Vec<PublishAction>,
    pub last_seen_time: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PublishPlan {
    pub idempotency_key: String,
    pub work_item_id: String,
    pub action: PublishAction,
    pub fencing_token: u64,
    pub expected_state_version: u64,
    pub expected_base_sha: String,
    pub expected_head_sha: String,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PublishDecision {
    Approved(PublishPlan),
    Rejected(BrokerErrorCode),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BrokerErrorCode {
    StorageUnavailable,
    ClockRollback,
    IdempotencyDuplicate,
    WorkItemMismatch,
    LeaseMissing,
    FencingSuperseded,
    LeaseExpired,
    WorkItemNotEligible,
    OwnerApprovalMissing,
    PromptDigestMismatch,
    StateVersionMismatch,
    BaseShaMismatch,
    HeadShaMismatch,
    PathNotAllowed,
    PathInvalid,
    ActionNotAllowed,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum BrokerPortError {
    #[error("authoritative storage unavailable")]
    StorageUnavailable,
    #[error("requested record not found")]
    NotFound,
    #[error("fencing token counter exhausted")]
    FencingTokenExhausted,
}

pub fn validate_relative_path(path: &str) -> Result<(), BrokerErrorCode> {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
    {
        return Err(BrokerErrorCode::PathInvalid);
    }

    let components: Vec<&str> = path.split('/').collect();
    if components
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(BrokerErrorCode::PathInvalid);
    }

    Ok(())
}

fn path_allowed(path: &str, allowed_paths: &[String]) -> bool {
    allowed_paths.iter().any(|allowed| {
        path == allowed
            || path
                .strip_prefix(allowed)
                .is_some_and(|suffix| suffix.starts_with('/'))
    })
}

/// Pure deterministic fencing evaluator. Validation order is contractual.
pub fn evaluate_publish(
    request: &PublishRequest,
    snapshot: &AuthoritySnapshot,
    now: i64,
) -> PublishDecision {
    let reject = |code| PublishDecision::Rejected(code);

    if !snapshot.storage_available {
        return reject(BrokerErrorCode::StorageUnavailable);
    }
    if now < snapshot.last_seen_time {
        return reject(BrokerErrorCode::ClockRollback);
    }
    if request.idempotency_key.trim().is_empty() {
        return reject(BrokerErrorCode::PathInvalid);
    }
    if request.work_item_id != snapshot.work_item_id {
        return reject(BrokerErrorCode::WorkItemMismatch);
    }
    if snapshot.current_worker_id.is_empty() || snapshot.current_fencing_token == 0 {
        return reject(BrokerErrorCode::LeaseMissing);
    }
    if request.fencing_token != snapshot.current_fencing_token
        || request.worker_id != snapshot.current_worker_id
    {
        return reject(BrokerErrorCode::FencingSuperseded);
    }
    if now >= snapshot.lease_expires_at {
        return reject(BrokerErrorCode::LeaseExpired);
    }
    if request.work_item_state != ProcessingState::Eligible
        || snapshot.work_item_state != ProcessingState::Eligible
    {
        return reject(BrokerErrorCode::WorkItemNotEligible);
    }
    if !request.owner_approved || !snapshot.owner_approved {
        return reject(BrokerErrorCode::OwnerApprovalMissing);
    }
    if request.prompt_digest != snapshot.prompt_digest {
        return reject(BrokerErrorCode::PromptDigestMismatch);
    }
    if request.expected_state_version != snapshot.state_version {
        return reject(BrokerErrorCode::StateVersionMismatch);
    }
    if request.base_sha != snapshot.base_sha {
        return reject(BrokerErrorCode::BaseShaMismatch);
    }
    if request.head_sha != snapshot.head_sha {
        return reject(BrokerErrorCode::HeadShaMismatch);
    }
    if request.changed_paths.is_empty() {
        return reject(BrokerErrorCode::PathNotAllowed);
    }

    for path in &request.changed_paths {
        if validate_relative_path(path).is_err() {
            return reject(BrokerErrorCode::PathInvalid);
        }
        if !path_allowed(path, &snapshot.allowed_paths) {
            return reject(BrokerErrorCode::PathNotAllowed);
        }
    }

    if !snapshot.allowed_actions.contains(&request.action) {
        return reject(BrokerErrorCode::ActionNotAllowed);
    }

    PublishDecision::Approved(PublishPlan {
        idempotency_key: request.idempotency_key.clone(),
        work_item_id: request.work_item_id.clone(),
        action: request.action,
        fencing_token: request.fencing_token,
        expected_state_version: request.expected_state_version,
        expected_base_sha: request.base_sha.clone(),
        expected_head_sha: request.head_sha.clone(),
        changed_paths: request.changed_paths.clone(),
    })
}

/// WorkItem authority port. Preserved as a synchronous compatibility API.
pub trait WorkItemPort {
    fn snapshot(&self, work_item_id: &str) -> Result<AuthoritySnapshot, BrokerPortError>;

    fn issue_token(
        &mut self,
        work_item_id: &str,
        worker_id: &str,
        expires_at: i64,
    ) -> Result<FencingToken, BrokerPortError>;
}

/// In-memory plan port. It is not a GitHub fact source.
pub trait GitHubPort {
    fn contains_idempotency_key(&self, key: &str) -> Result<bool, BrokerPortError>;
    fn record_plan(&mut self, plan: PublishPlan) -> Result<(), BrokerPortError>;
}

#[derive(Debug, Default)]
pub struct MemoryWorkItemPort {
    snapshots: HashMap<String, AuthoritySnapshot>,
    counters: HashMap<String, u64>,
}

impl MemoryWorkItemPort {
    pub fn insert(&mut self, snapshot: AuthoritySnapshot) {
        self.counters
            .entry(snapshot.work_item_id.clone())
            .and_modify(|counter| {
                *counter = (*counter).max(snapshot.current_fencing_token);
            })
            .or_insert(snapshot.current_fencing_token);

        self.snapshots
            .insert(snapshot.work_item_id.clone(), snapshot);
    }
}

impl WorkItemPort for MemoryWorkItemPort {
    fn snapshot(&self, work_item_id: &str) -> Result<AuthoritySnapshot, BrokerPortError> {
        self.snapshots
            .get(work_item_id)
            .cloned()
            .ok_or(BrokerPortError::NotFound)
    }

    fn issue_token(
        &mut self,
        work_item_id: &str,
        worker_id: &str,
        expires_at: i64,
    ) -> Result<FencingToken, BrokerPortError> {
        let counter = self.counters.entry(work_item_id.to_owned()).or_insert(0);
        *counter = counter
            .checked_add(1)
            .ok_or(BrokerPortError::FencingTokenExhausted)?;

        let snapshot = self
            .snapshots
            .get_mut(work_item_id)
            .ok_or(BrokerPortError::NotFound)?;

        snapshot.current_worker_id = worker_id.to_owned();
        snapshot.current_fencing_token = *counter;
        snapshot.lease_expires_at = expires_at;
        snapshot.state_version = snapshot
            .state_version
            .checked_add(1)
            .ok_or(BrokerPortError::FencingTokenExhausted)?;

        Ok(FencingToken {
            work_item_id: work_item_id.to_owned(),
            worker_id: worker_id.to_owned(),
            value: *counter,
            expires_at,
        })
    }
}

#[derive(Debug, Default)]
pub struct MemoryGitHubPort {
    seen_keys: HashSet<String>,
    plans: Vec<PublishPlan>,
}

impl MemoryGitHubPort {
    pub fn plan_count(&self) -> usize {
        self.plans.len()
    }
}

impl GitHubPort for MemoryGitHubPort {
    fn contains_idempotency_key(&self, key: &str) -> Result<bool, BrokerPortError> {
        Ok(self.seen_keys.contains(key))
    }

    fn record_plan(&mut self, plan: PublishPlan) -> Result<(), BrokerPortError> {
        if self.seen_keys.contains(&plan.idempotency_key) {
            return Err(BrokerPortError::StorageUnavailable);
        }
        self.seen_keys.insert(plan.idempotency_key.clone());
        self.plans.push(plan);
        Ok(())
    }
}

/// Legacy synchronous facade. Its semantics remain unchanged.
pub fn plan_with_ports<W: WorkItemPort, G: GitHubPort>(
    request: &PublishRequest,
    work_items: &W,
    github: &G,
    now: i64,
) -> Result<PublishDecision, BrokerPortError> {
    if github.contains_idempotency_key(&request.idempotency_key)? {
        return Ok(PublishDecision::Rejected(
            BrokerErrorCode::IdempotencyDuplicate,
        ));
    }

    let snapshot = work_items.snapshot(&request.work_item_id)?;
    Ok(evaluate_publish(request, &snapshot, now))
}

/// Legacy synchronous facade. It records an inert plan only.
pub fn record_approved_plan<G: GitHubPort>(
    decision: &PublishDecision,
    github: &mut G,
) -> Result<(), BrokerPortError> {
    match decision {
        PublishDecision::Approved(plan) => github.record_plan(plan.clone()),
        PublishDecision::Rejected(_) => Ok(()),
    }
}
