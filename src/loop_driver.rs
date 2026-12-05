//! Deterministic, model-free event and decision orchestration.
//!
//! Digests in this sandbox implementation use FNV-1a 64-bit. They provide
//! deterministic correlation, not cryptographic authentication.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use thiserror::Error;
use uuid::Uuid;

pub const MAX_STATE_PACKET_BYTES: usize = 32 * 1024;
pub const DIGEST_PREFIX: &str = "sha256-v2";
pub const STATE_PACKET_DOMAIN: &[u8] = b"ai-memory-adapter/state-packet/v2\0";
pub const RESEARCH_SCOPE_DOMAIN: &[u8] = b"ai-memory-adapter/research-scope/v1\0";
pub const DEFAULT_DEEP_RESEARCH_EFFORT_PERCENT: u8 = 55;
pub const HIGH_RISK_DEEP_RESEARCH_EFFORT_PERCENT: u8 = 65;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    JobTerminal,
    PrCheckCompleted,
    ReviewSubmitted,
}

impl EventType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JobTerminal => "job.terminal",
            Self::PrCheckCompleted => "pr.check_completed",
            Self::ReviewSubmitted => "review.submitted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventEnvelope {
    pub contract_version: String,
    pub repository_id: u64,
    pub delivery_id: String,
    pub event_type: String,
    pub entity_number: u64,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommonPayload {
    pub repository_id: u64,
    pub delivery_id: String,
    pub work_item_id: String,
    pub target_revision: String,
    pub work_category: String,
    pub approved_prompt_digest: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobTerminalPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub job_id: String,
    pub terminal_status: TerminalStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrCheckCompletedPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub pr_number: u64,
    pub head_sha: String,
    pub base_sha: String,
    pub conclusion: CheckConclusion,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckConclusion {
    Success,
    Failure,
    Cancelled,
    Neutral,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewSubmittedPayload {
    #[serde(flatten)]
    pub common: CommonPayload,
    pub pr_number: u64,
    pub review_id: String,
    pub review_state: ReviewState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProcessingState {
    Discovered,
    Eligible,
    Queued,
    Leased,
    Running,
    EvidencePending,
    Completed,
    Blocked,
    RetryWait,
    DeadLetter,
    Cancelled,
    Superseded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEvent {
    pub event_type: EventType,
    pub common: CommonPayload,
    pub entity_number: u64,
    pub delivery_key: String,
    pub work_key: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DriverError {
    #[error("unsupported contract version")]
    UnsupportedContract,
    #[error("unknown event type")]
    UnknownEvent,
    #[error("event payload is invalid")]
    InvalidPayload,
    #[error("event envelope and payload disagree")]
    EnvelopeMismatch,
    #[error("required identifier is empty")]
    EmptyIdentifier,
    #[error("state packet exceeds maximum size")]
    PacketTooLarge,
    #[error("decision request has expired")]
    DecisionTimeout,
    #[error("decision action is not allowed")]
    ActionNotAllowed,
    #[error("decision receipt does not match request")]
    ReceiptMismatch,
    #[error("duplicate delivery")]
    DuplicateDelivery,
    #[error("duplicate work item")]
    DuplicateWork,
}

mod event_decision;
mod research;

pub use event_decision::*;
pub use research::*;
