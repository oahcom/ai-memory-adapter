//! Structured, head-bound independent review verdicts.
//!
//! A verdict is evidence for the merge gate, not a merge or publish
//! authorization.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::loop_driver::AllowedAction;
use crate::review_context::{valid_git_sha, verify_context_hash, ReviewerContext};

pub const REVIEW_VERDICT_SCHEMA_VERSION: u64 = 1;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerdictStatus {
    Complete,
    Incomplete,
    NotIndependent,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HopVerdict {
    Approve,
    RequestChanges,
    Reject,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Critical,
    High,
    Medium,
    Low,
    Informational,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceRef {
    pub evidence_id: String,
    pub source_ref: String,
    pub head_sha: String,
    pub context_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewFinding {
    pub finding_id: String,
    pub severity: FindingSeverity,
    pub title: String,
    pub description: String,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewVerdict {
    pub schema_version: u64,
    pub status: VerdictStatus,
    pub verdict: Option<HopVerdict>,
    pub reviewed_base_sha: String,
    pub reviewed_head_sha: String,
    pub context_hash: String,
    pub reviewer_account_id: String,
    pub reviewer_session_id: String,
    pub evidence_refs: Vec<EvidenceRef>,
    pub findings: Vec<ReviewFinding>,
    pub reason: Option<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ReviewVerdictError {
    #[error("unsupported verdict schema version")]
    UnsupportedSchema,
    #[error("invalid reviewed Git SHA")]
    InvalidGitSha,
    #[error("reviewed head SHA does not match current head")]
    HeadShaMismatch,
    #[error("reviewed base SHA does not match context")]
    BaseShaMismatch,
    #[error("context hash does not match")]
    ContextHashMismatch,
    #[error("reviewer identity does not match context")]
    ReviewerIdentityMismatch,
    #[error("complete verdict requires a Hop verdict")]
    MissingHopVerdict,
    #[error("non-complete verdict cannot contain a Hop verdict")]
    UnexpectedHopVerdict,
    #[error("incomplete verdict requires a reason")]
    MissingReason,
    #[error("invalid evidence reference")]
    InvalidEvidenceReference,
    #[error("finding references unknown evidence")]
    UnknownFindingEvidence,
    #[error("verdict serialization failed")]
    SerializationFailed,
    #[error("verdict is not eligible for a merge gate")]
    VerdictNotComplete,
}

impl ReviewVerdict {
    pub fn validate(&self) -> Result<(), ReviewVerdictError> {
        if self.schema_version != REVIEW_VERDICT_SCHEMA_VERSION {
            return Err(ReviewVerdictError::UnsupportedSchema);
        }

        if !valid_git_sha(&self.reviewed_base_sha) || !valid_git_sha(&self.reviewed_head_sha) {
            return Err(ReviewVerdictError::InvalidGitSha);
        }

        if self.context_hash.trim().is_empty()
            || self.reviewer_account_id.trim().is_empty()
            || self.reviewer_session_id.trim().is_empty()
        {
            return Err(ReviewVerdictError::ReviewerIdentityMismatch);
        }

        match self.status {
            VerdictStatus::Complete => {
                if self.verdict.is_none() {
                    return Err(ReviewVerdictError::MissingHopVerdict);
                }
            }
            VerdictStatus::Incomplete | VerdictStatus::NotIndependent => {
                if self.verdict.is_some() {
                    return Err(ReviewVerdictError::UnexpectedHopVerdict);
                }

                if self.reason.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(ReviewVerdictError::MissingReason);
                }
            }
        }

        for evidence in &self.evidence_refs {
            if evidence.evidence_id.trim().is_empty()
                || evidence.source_ref.trim().is_empty()
                || evidence.context_hash != self.context_hash
                || evidence.head_sha != self.reviewed_head_sha
            {
                return Err(ReviewVerdictError::InvalidEvidenceReference);
            }
        }

        for finding in &self.findings {
            if finding.finding_id.trim().is_empty()
                || finding.title.trim().is_empty()
                || finding.description.trim().is_empty()
                || finding.evidence_refs.iter().any(|reference| {
                    !self
                        .evidence_refs
                        .iter()
                        .any(|evidence| evidence.evidence_id == *reference)
                })
            {
                return Err(ReviewVerdictError::UnknownFindingEvidence);
            }
        }

        Ok(())
    }

    pub fn validate_for_context(
        &self,
        context: &ReviewerContext,
        current_base_sha: &str,
        current_head_sha: &str,
    ) -> Result<(), ReviewVerdictError> {
        self.validate()?;

        if self.reviewed_base_sha != current_base_sha || context.base_sha != current_base_sha {
            return Err(ReviewVerdictError::BaseShaMismatch);
        }

        if self.reviewed_head_sha != current_head_sha || context.head_sha != current_head_sha {
            return Err(ReviewVerdictError::HeadShaMismatch);
        }

        verify_context_hash(context).map_err(|_| ReviewVerdictError::ContextHashMismatch)?;

        if self.context_hash != context.context_hash {
            return Err(ReviewVerdictError::ContextHashMismatch);
        }

        if self.reviewer_account_id != context.reviewer_account_id
            || self.reviewer_session_id != context.reviewer_session_id
        {
            return Err(ReviewVerdictError::ReviewerIdentityMismatch);
        }

        Ok(())
    }

    pub fn is_valid_for_head(&self, current_head_sha: &str) -> bool {
        self.validate().is_ok()
            && self.status == VerdictStatus::Complete
            && valid_git_sha(current_head_sha)
            && self.reviewed_head_sha == current_head_sha
    }

    pub fn allowed_action(&self) -> AllowedAction {
        match (self.status, self.verdict) {
            (VerdictStatus::Complete, Some(HopVerdict::Approve)) => AllowedAction::Continue,
            (VerdictStatus::Complete, Some(HopVerdict::RequestChanges)) => AllowedAction::Retry,
            (VerdictStatus::Complete, Some(HopVerdict::Reject)) => AllowedAction::Block,
            (VerdictStatus::Incomplete, None) => AllowedAction::RequestEvidence,
            (VerdictStatus::NotIndependent, None) => AllowedAction::Block,
            _ => AllowedAction::Block,
        }
    }

    /// A completed approval is necessary but never sufficient for publishing.
    pub fn merge_gate_eligible(
        &self,
        context: &ReviewerContext,
        current_base_sha: &str,
        current_head_sha: &str,
    ) -> bool {
        self.status == VerdictStatus::Complete
            && self.verdict == Some(HopVerdict::Approve)
            && self
                .validate_for_context(context, current_base_sha, current_head_sha)
                .is_ok()
    }

    pub fn to_json(&self) -> Result<String, ReviewVerdictError> {
        self.validate()?;

        serde_json::to_string(self).map_err(|_| ReviewVerdictError::SerializationFailed)
    }

    pub fn from_json(value: &str) -> Result<Self, ReviewVerdictError> {
        let verdict: Self =
            serde_json::from_str(value).map_err(|_| ReviewVerdictError::SerializationFailed)?;

        verdict.validate()?;
        Ok(verdict)
    }
}

pub fn verdict_is_invalidated_by_head_sha_drift(
    verdict: &ReviewVerdict,
    current_head_sha: &str,
) -> bool {
    !verdict.is_valid_for_head(current_head_sha)
}
