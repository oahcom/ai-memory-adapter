use super::{ContextRecord, REVIEWER_POLICY_VERSION};
use crate::convergence::sha256;
use crate::review_context::valid_git_sha;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const REVIEW_CONTEXT_SCHEMA_VERSION: u64 = 3;
pub const NR_001_DISCLOSURE: &str = "This separation is conversation/context isolation only. It does not establish model independence, provider independence, runtime/environment independence, or statistical independence, and must not be represented as multi-model consensus.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateReviewBinding {
    pub work_item_id: String,
    pub candidate_id: String,
    pub repository: String,
    pub base_sha: String,
    pub head_sha: String,
    pub tree_sha: String,
    pub reviewer_session_id: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewIdentity {
    pub reviewer_account_id: String,
    pub implementer_account_id: String,
    pub reviewer_session_id: String,
    pub implementer_session_id: String,
    pub independent_account_binding: bool,
    pub independent_session_created: bool,
}

impl ReviewIdentity {
    pub fn validate(&self) -> Result<(), ReviewContextError> {
        if self.reviewer_account_id.trim().is_empty()
            || self.implementer_account_id.trim().is_empty()
        {
            return Err(ReviewContextError::MissingReviewerAccount);
        }

        if self.reviewer_account_id == self.implementer_account_id {
            return Err(ReviewContextError::SharedAccount);
        }

        if !self.independent_account_binding {
            return Err(ReviewContextError::UnverifiedAccountBinding);
        }

        if self.reviewer_session_id.trim().is_empty()
            || self.implementer_session_id.trim().is_empty()
        {
            return Err(ReviewContextError::MissingReviewerSession);
        }

        if self.reviewer_session_id == self.implementer_session_id {
            return Err(ReviewContextError::SharedSession);
        }

        if !self.independent_session_created {
            return Err(ReviewContextError::UnverifiedSessionCreation);
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    FrozenSpecification,
    GitDiff,
    RepoContext,
    TrustedCi,
    TrustedTestRunner,
    TrustedTool,
    TrustedReviewer,
    TrustedGit,
    TrustedSandbox,
    Untrusted,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceDocument {
    pub content: String,
    pub source: EvidenceSource,
    pub source_ref: String,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
}

impl EvidenceDocument {
    pub(super) fn validate(&self) -> Result<(), ReviewContextError> {
        if self.content.trim().is_empty() || self.source_ref.trim().is_empty() {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.source == EvidenceSource::Untrusted {
            return Err(ReviewContextError::UntrustedSource);
        }

        Ok(())
    }

    pub(super) fn validate_repo_context(
        &self,
        expected_head: &str,
    ) -> Result<(), ReviewContextError> {
        if self.source != EvidenceSource::RepoContext {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.content.trim().is_empty() || self.source_ref.trim().is_empty() {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.base_sha.is_some() || self.head_sha.as_deref() != Some(expected_head) {
            return Err(ReviewContextError::HeadShaMismatch);
        }

        Ok(())
    }
}

/// Evidence that the reviewer session was independently requested and
/// created, and that the attestation is bound to the reviewed head.
///
/// `attestation_hash` is SHA-256 over the JSON serialization of this
/// structure with `attestation_hash` cleared. The serialization uses
/// serde_json's deterministic struct-field order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewerSessionAttestation {
    pub reviewer_session_id: String,
    pub implementer_session_id: String,
    pub reviewer_account_id: String,
    pub implementer_account_id: String,
    pub new_session_requested: bool,
    pub session_created_by_new: bool,
    pub conversation_id: String,
    pub implementer_conversation_id: String,
    pub reviewed_head_sha: String,
    pub context_hash: String,
    pub attestation_hash: String,
}

/// Recomputes the attestation digest after clearing the stored digest field.
pub fn recompute_session_attestation_hash(
    attestation: &ReviewerSessionAttestation,
) -> Result<String, ReviewContextError> {
    let mut unhashed = attestation.clone();
    unhashed.attestation_hash.clear();

    let encoded =
        serde_json::to_vec(&unhashed).map_err(|_| ReviewContextError::SerializationFailed)?;
    Ok(sha256(&encoded))
}

/// Validates the attestation in the contract-defined order:
/// identifiers, account separation, session separation, conversation
/// separation, new-session assertions, reviewed-head syntax and binding,
/// nonempty context binding, and finally the recomputed attestation hash.
pub fn verify_reviewer_session_attestation(
    attestation: &ReviewerSessionAttestation,
    expected_head: &str,
) -> Result<(), ReviewContextError> {
    if attestation.reviewer_session_id.trim().is_empty()
        || attestation.implementer_session_id.trim().is_empty()
        || attestation.reviewer_account_id.trim().is_empty()
        || attestation.implementer_account_id.trim().is_empty()
        || attestation.conversation_id.trim().is_empty()
        || attestation.implementer_conversation_id.trim().is_empty()
    {
        return Err(ReviewContextError::UnverifiedSessionCreation);
    }

    if attestation.reviewer_account_id == attestation.implementer_account_id {
        return Err(ReviewContextError::SharedAccount);
    }

    if attestation.reviewer_session_id == attestation.implementer_session_id {
        return Err(ReviewContextError::SharedSession);
    }

    if attestation.conversation_id == attestation.implementer_conversation_id {
        return Err(ReviewContextError::UnverifiedSessionCreation);
    }

    if !attestation.new_session_requested || !attestation.session_created_by_new {
        return Err(ReviewContextError::UnverifiedSessionCreation);
    }

    if !valid_git_sha(&attestation.reviewed_head_sha) {
        return Err(ReviewContextError::InvalidGitSha);
    }

    if attestation.reviewed_head_sha != expected_head {
        return Err(ReviewContextError::HeadShaMismatch);
    }

    if attestation.context_hash.trim().is_empty() {
        return Err(ReviewContextError::ContextHashMismatch);
    }

    let expected_hash = recompute_session_attestation_hash(attestation)?;

    if attestation.attestation_hash != expected_hash {
        return Err(ReviewContextError::ContextHashMismatch);
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Ci,
    Test,
    Clippy,
    Format,
    Other,
    /// Implementer-supplied research material; always remains untrusted.
    ResearchArtifact,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeterministicCheck {
    pub check_id: String,
    pub kind: CheckKind,
    pub command: String,
    pub result: String,
    pub source_ref: String,
    pub head_sha: String,
    pub trusted_executor: bool,
    pub completed: bool,
}

impl DeterministicCheck {
    pub(super) fn validate(&self, expected_head: &str) -> Result<(), ReviewContextError> {
        if self.check_id.trim().is_empty()
            || self.command.trim().is_empty()
            || self.result.trim().is_empty()
            || self.source_ref.trim().is_empty()
        {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.kind == CheckKind::ResearchArtifact {
            if self.trusted_executor || !self.completed || self.head_sha != expected_head {
                return Err(ReviewContextError::ResearchArtifactInvalid);
            }
            return Ok(());
        }

        if !self.trusted_executor {
            return Err(ReviewContextError::UntrustedSource);
        }

        if !self.completed {
            return Err(ReviewContextError::IncompleteSourceSet);
        }

        if self.head_sha != expected_head {
            return Err(ReviewContextError::HeadShaMismatch);
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthorRole {
    Reviewer,
    Implementer,
    Coordinator,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FindingState {
    Open,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    GitCommit,
    CiRun,
    SandboxEvidence,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Anchor {
    pub anchor_id: String,
    pub kind: AnchorKind,
    pub source: EvidenceSource,
    pub source_ref: String,
    pub base_sha: String,
    pub head_sha: String,
    pub trusted_source: bool,
}

impl Anchor {
    pub(super) fn validate(
        &self,
        expected_base: &str,
        expected_head: &str,
    ) -> Result<(), ReviewContextError> {
        if !valid_git_sha(&self.base_sha) || !valid_git_sha(&self.head_sha) {
            return Err(ReviewContextError::InvalidGitSha);
        }

        if !self.trusted_source
            || self.source == EvidenceSource::Untrusted
            || self.source_ref.trim().is_empty()
            || self.anchor_id.trim().is_empty()
        {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.base_sha != expected_base || self.head_sha != expected_head {
            return Err(ReviewContextError::AnchorStale);
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IsolationAttestation {
    pub policy_version: Option<String>,
    pub isolation_proof_present: bool,
    pub precompiled: bool,
    pub precompiled_mixed_context: bool,
    pub source_provenance_complete: bool,
    pub filter_completed: bool,
    pub result_complete: bool,
}

impl IsolationAttestation {
    pub(super) fn validate(&self) -> Result<(), ReviewContextError> {
        if self.policy_version.as_deref() != Some(REVIEWER_POLICY_VERSION) {
            return Err(ReviewContextError::MissingIsolationPolicy);
        }

        if self.precompiled && self.precompiled_mixed_context {
            return Err(ReviewContextError::MixedPrecompiledContext);
        }

        if !self.isolation_proof_present {
            return Err(ReviewContextError::IsolationProofMissing);
        }

        if !self.source_provenance_complete {
            return Err(ReviewContextError::UntrustedSource);
        }

        if !self.filter_completed {
            return Err(ReviewContextError::FilterExecutionFailed);
        }

        if !self.result_complete {
            return Err(ReviewContextError::IncompleteSourceSet);
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewContextInput {
    pub identity: ReviewIdentity,
    pub repository_id: String,
    pub work_item_id: String,
    pub candidate_id: String,
    pub tree_sha: String,
    pub handoff_target_repository_id: Option<String>,
    pub cross_repository_handoff_verified: bool,
    pub base_sha: String,
    pub head_sha: String,
    pub target_revision: String,
    pub approved_prompt_digest: String,
    pub allowed_paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub frozen_spec: EvidenceDocument,
    pub diff: EvidenceDocument,
    pub repo_context: Option<EvidenceDocument>,
    pub session_attestation: Option<ReviewerSessionAttestation>,
    pub checks: Vec<DeterministicCheck>,
    pub records: Vec<ContextRecord>,
    pub anchors: Vec<Anchor>,
    pub isolation: IsolationAttestation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextBudget {
    pub max_chars: usize,
    pub used_chars: usize,
    pub entries_returned: usize,
    pub entries_omitted: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextAnchors {
    pub base_sha: String,
    pub head_sha: String,
    pub anchor_set_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewerResearchScope {
    pub work_item_id: String,
    pub target_revision: String,
    pub approved_prompt_digest: String,
    pub allowed_paths: Vec<String>,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewerContext {
    pub schema_version: u64,
    pub compiler_version: String,
    pub policy_version: String,
    pub repository_id: String,
    pub reviewer_account_id: String,
    pub reviewer_session_id: String,
    pub nr_001_disclosure: String,
    pub frozen_spec: EvidenceDocument,
    pub repo_context: EvidenceDocument,
    pub session_attestation: ReviewerSessionAttestation,
    pub base_sha: String,
    pub head_sha: String,
    pub research_scope: ReviewerResearchScope,
    pub diff: EvidenceDocument,
    pub checks: Vec<DeterministicCheck>,
    pub findings: Vec<ContextRecord>,
    pub anchors: Vec<Anchor>,
    pub budget: ContextBudget,
    pub anchors_metadata: ContextAnchors,
    pub context_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileOptions {
    pub max_chars: usize,
    pub findings_open_only: bool,
    pub include_attempts: bool,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            max_chars: crate::context::policy::DEFAULT_REVIEWER_MAX_CHARS,
            findings_open_only: false,
            include_attempts: false,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ReviewContextError {
    #[error("reviewer account identifier is missing")]
    MissingReviewerAccount,
    #[error("reviewer and implementer share an account")]
    SharedAccount,
    #[error("reviewer session identifier is missing")]
    MissingReviewerSession,
    #[error("reviewer and implementer share a session")]
    SharedSession,
    #[error("independent account binding is unverified")]
    UnverifiedAccountBinding,
    #[error("independent session creation is unverified")]
    UnverifiedSessionCreation,
    #[error("reviewer isolation policy is missing or unsupported")]
    MissingIsolationPolicy,
    #[error("authenticated candidate-bound reviewer authorization is invalid")]
    CandidateAuthorizationInvalid,
    #[error("precompiled context contains mixed visibility")]
    MixedPrecompiledContext,
    #[error("reviewer isolation proof is missing")]
    IsolationProofMissing,
    #[error("reviewer visibility filter failed")]
    FilterExecutionFailed,
    #[error("source dataset is incomplete")]
    IncompleteSourceSet,
    #[error("research artifact is malformed, stale, or incorrectly bound")]
    ResearchArtifactInvalid,
    #[error("evidence source is not trusted")]
    UntrustedSource,
    #[error("author role cannot be verified")]
    UnverifiedAuthorRole,
    #[error("repository context evidence is missing")]
    MissingRepoContext,
    #[error("anti-pattern evidence is incomplete")]
    IncompleteAntiPatternEvidence,
    #[error("context hash does not match its contents")]
    ContextHashMismatch,
    #[error("invalid Git SHA")]
    InvalidGitSha,
    #[error("evidence does not match the requested head SHA")]
    HeadShaMismatch,
    #[error("anchor does not match the requested base/head")]
    AnchorStale,
    #[error("cross-repository handoff is not verified")]
    UnverifiedRepositoryHandoff,
    #[error("context budget is zero")]
    ZeroBudget,
    #[error("mandatory reviewer context exceeds its budget")]
    ContextTooLarge,
    #[error("context serialization failed")]
    SerializationFailed,
}
