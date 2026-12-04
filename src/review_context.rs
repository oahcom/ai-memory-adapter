//! Legacy reviewer-context compatibility and verification helpers.
//!
//! Reviewer isolation is enforced before evidence is exposed. Implementer
//! records are filtered, while unverifiable or mixed precompiled datasets
//! are rejected in their entirety.
//!
//! Production memory compilation has one entry point: `ContextCompiler` via
//! `memory-stdio` v0.2 `compile_context`. The reviewer-specific compiler below
//! is retained only as a compatibility layer for existing callers and tests;
//! new production integrations must not introduce a second compilation path.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::context::policy::REVIEWER_POLICY_VERSION;
use crate::{
    convergence::sha256,
    so_mcp_authority::{
        verify_purpose_envelope_at, AuthenticatedTrustRoot, PurposeEnvelope,
        VerifiedPurposeEnvelope,
    },
};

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
    fn validate(&self) -> Result<(), ReviewContextError> {
        if self.content.trim().is_empty() || self.source_ref.trim().is_empty() {
            return Err(ReviewContextError::UntrustedSource);
        }

        if self.source == EvidenceSource::Untrusted {
            return Err(ReviewContextError::UntrustedSource);
        }

        Ok(())
    }

    fn validate_repo_context(&self, expected_head: &str) -> Result<(), ReviewContextError> {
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
    fn validate(&self, expected_head: &str) -> Result<(), ReviewContextError> {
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
pub enum RecordKind {
    Finding,
    Attempt,
    AntiPattern,
    Conversation,
    SessionSummary,
    MixedContext,
    ExecutionResult,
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
pub struct ContextRecord {
    pub record_id: String,
    pub kind: RecordKind,
    pub author_role: AuthorRole,
    pub source: EvidenceSource,
    pub source_ref: String,
    pub state: Option<FindingState>,
    pub content: String,
    pub trusted: bool,
    pub visibility_verified: bool,
}

impl ContextRecord {
    fn is_allowed_reviewer_finding(&self) -> bool {
        self.kind == RecordKind::Finding
            && self.author_role == AuthorRole::Reviewer
            && self.source == EvidenceSource::TrustedReviewer
            && self.trusted
            && self.visibility_verified
            && self.state.is_some()
            && !self.record_id.trim().is_empty()
            && !self.source_ref.trim().is_empty()
            && !self.content.trim().is_empty()
    }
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
    fn validate(&self, expected_base: &str, expected_head: &str) -> Result<(), ReviewContextError> {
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
    fn validate(&self) -> Result<(), ReviewContextError> {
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

pub fn valid_git_sha(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn verify_repository_handoff(input: &ReviewContextInput) -> Result<(), ReviewContextError> {
    if input.repository_id.trim().is_empty() {
        return Err(ReviewContextError::UntrustedSource);
    }

    if let Some(target) = &input.handoff_target_repository_id {
        if target.trim().is_empty() {
            return Err(ReviewContextError::UntrustedSource);
        }

        if target != &input.repository_id && !input.cross_repository_handoff_verified {
            return Err(ReviewContextError::UnverifiedRepositoryHandoff);
        }
    }

    Ok(())
}

fn serialized_chars<T: Serialize>(value: &T) -> Result<usize, ReviewContextError> {
    let encoded =
        serde_json::to_string(value).map_err(|_| ReviewContextError::SerializationFailed)?;
    Ok(encoded.chars().count())
}

fn stable_hash<T: Serialize>(value: &T) -> Result<String, ReviewContextError> {
    let encoded = serde_json::to_vec(value).map_err(|_| ReviewContextError::SerializationFailed)?;
    Ok(sha256(&encoded))
}

/// Recomputes the context hash from the complete context payload.
///
/// The stored `context_hash` field is cleared before hashing because the
/// compiler creates the original hash over the context with that field empty.
pub fn verify_context_hash(context: &ReviewerContext) -> Result<(), ReviewContextError> {
    let expected_hash = recompute_context_hash(context)?;

    if context.context_hash != expected_hash {
        return Err(ReviewContextError::ContextHashMismatch);
    }

    Ok(())
}

/// Recomputes the deterministic schema-v3 context digest. This does not
/// authenticate the context; callers must still verify its attestation.
pub fn recompute_context_hash(context: &ReviewerContext) -> Result<String, ReviewContextError> {
    let mut unhashed_context = context.clone();
    unhashed_context.context_hash.clear();
    stable_hash(&unhashed_context)
}

fn verify_attestation_identity(
    attestation: &ReviewerSessionAttestation,
    identity: &ReviewIdentity,
) -> Result<(), ReviewContextError> {
    if attestation.reviewer_account_id != identity.reviewer_account_id
        || attestation.implementer_account_id != identity.implementer_account_id
        || attestation.reviewer_session_id != identity.reviewer_session_id
        || attestation.implementer_session_id != identity.implementer_session_id
    {
        return Err(ReviewContextError::UnverifiedSessionCreation);
    }

    Ok(())
}

/// Candidate-bound entry point. Both signatures are verified against the independently
/// authenticated trust root before any evidence is compiled into Reviewer-visible context.
pub fn compile_context_authenticated(
    input: ReviewContextInput,
    options: CompileOptions,
    trust_root: &AuthenticatedTrustRoot,
    isolation_envelope: PurposeEnvelope,
    reviewer_authorization: PurposeEnvelope,
    binding: &CandidateReviewBinding,
) -> Result<ReviewerContext, ReviewContextError> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ReviewContextError::CandidateAuthorizationInvalid)?
        .as_secs()
        .try_into()
        .map_err(|_| ReviewContextError::CandidateAuthorizationInvalid)?;
    compile_context_authenticated_at(
        input,
        options,
        trust_root,
        isolation_envelope,
        reviewer_authorization,
        binding,
        now,
    )
}

/// Internal deterministic seam; not part of the public caller-controlled API.
pub(crate) fn compile_context_authenticated_at(
    input: ReviewContextInput,
    options: CompileOptions,
    trust_root: &AuthenticatedTrustRoot,
    isolation_envelope: PurposeEnvelope,
    reviewer_authorization: PurposeEnvelope,
    binding: &CandidateReviewBinding,
    now: i64,
) -> Result<ReviewerContext, ReviewContextError> {
    if binding.work_item_id.trim().is_empty()
        || binding.candidate_id.trim().is_empty()
        || binding.repository != input.repository_id
        || binding.work_item_id != input.work_item_id
        || binding.candidate_id != input.candidate_id
        || binding.tree_sha != input.tree_sha
        || binding.base_sha != input.base_sha
        || binding.head_sha != input.head_sha
        || binding.reviewer_session_id != input.identity.reviewer_session_id
        || !valid_git_sha(&binding.base_sha)
        || !valid_git_sha(&binding.head_sha)
        || !valid_git_sha(&binding.tree_sha)
        || binding.expires_at <= now
    {
        return Err(ReviewContextError::CandidateAuthorizationInvalid);
    }
    let isolation = verify_purpose_envelope_at(
        trust_root,
        isolation_envelope,
        "isolation-attestation",
        "ma.reviewer-context",
        now,
    )
    .map_err(|_| ReviewContextError::IsolationProofMissing)?;
    let authorization = verify_purpose_envelope_at(
        trust_root,
        reviewer_authorization.clone(),
        "reviewer-authorization",
        "ma.reviewer-context",
        now,
    )
    .map_err(|_| ReviewContextError::CandidateAuthorizationInvalid)?;
    if isolation.signer_identity() == authorization.signer_identity()
        || isolation.key_id() == authorization.key_id()
    {
        return Err(ReviewContextError::IsolationProofMissing);
    }
    verify_isolation_claims(&isolation, &input.isolation)?;
    verify_candidate_authorization(&authorization, binding, &input)?;
    compile_context_unverified(input, options)
}

fn verify_isolation_claims(
    verified: &VerifiedPurposeEnvelope,
    attestation: &IsolationAttestation,
) -> Result<(), ReviewContextError> {
    let claims = verified.claims();
    let expected_policy = claims
        .get("policy_version")
        .and_then(serde_json::Value::as_str);
    let disclosure = claims
        .get("nr_001_disclosure")
        .and_then(serde_json::Value::as_str);
    let flags_match = claims
        .get("isolation_proof_present")
        .and_then(serde_json::Value::as_bool)
        == Some(attestation.isolation_proof_present)
        && claims
            .get("precompiled")
            .and_then(serde_json::Value::as_bool)
            == Some(attestation.precompiled)
        && claims
            .get("precompiled_mixed_context")
            .and_then(serde_json::Value::as_bool)
            == Some(attestation.precompiled_mixed_context)
        && claims
            .get("source_provenance_complete")
            .and_then(serde_json::Value::as_bool)
            == Some(attestation.source_provenance_complete)
        && claims
            .get("filter_completed")
            .and_then(serde_json::Value::as_bool)
            == Some(attestation.filter_completed)
        && claims
            .get("result_complete")
            .and_then(serde_json::Value::as_bool)
            == Some(attestation.result_complete);
    if expected_policy != Some(REVIEWER_POLICY_VERSION)
        || attestation.policy_version.as_deref() != Some(REVIEWER_POLICY_VERSION)
        || disclosure != Some(NR_001_DISCLOSURE)
        || !flags_match
    {
        return Err(ReviewContextError::IsolationProofMissing);
    }
    // Once the signed claims are proven to match the caller-visible structure,
    // preserve the policy's specific fail-closed diagnostics.
    attestation.validate()
}

fn verify_candidate_authorization(
    verified: &VerifiedPurposeEnvelope,
    binding: &CandidateReviewBinding,
    input: &ReviewContextInput,
) -> Result<(), ReviewContextError> {
    let claims = verified.claims();
    let exact = [
        ("work_item_id", binding.work_item_id.as_str()),
        ("candidate_id", binding.candidate_id.as_str()),
        ("repo", binding.repository.as_str()),
        ("base_sha", binding.base_sha.as_str()),
        ("head_sha", binding.head_sha.as_str()),
        ("tree_sha", binding.tree_sha.as_str()),
        ("reviewer_session_id", binding.reviewer_session_id.as_str()),
    ]
    .iter()
    .all(|(key, value)| claims.get(*key).and_then(serde_json::Value::as_str) == Some(*value));
    let artifact_types = claims
        .get("artifact_types")
        .and_then(serde_json::Value::as_array);
    let artifacts_bound = artifact_types.is_some_and(|items| {
        items
            .iter()
            .any(|item| item.as_str() == Some("CANDIDATE_REPO_CONTEXT_SNAPSHOT"))
            && items
                .iter()
                .any(|item| item.as_str() == Some("CANDIDATE_UNIFIED_DIFF"))
    });
    // These top-level claims are part of the signed reviewer authorization,
    // independently binding the actual candidate source-tree and diff bytes.
    let source_tree_digest = claims
        .get("source_tree_digest")
        .and_then(serde_json::Value::as_str);
    let unified_diff_digest = claims
        .get("unified_diff_digest")
        .and_then(serde_json::Value::as_str);
    let valid_sha256 = |digest: &str| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let repo_context = input
        .repo_context
        .as_ref()
        .ok_or(ReviewContextError::MissingRepoContext)?;
    let actual_source_tree_digest = crate::convergence::sha256(repo_context.content.as_bytes());
    let actual_unified_diff_digest = crate::convergence::sha256(input.diff.content.as_bytes());
    let artifact_digests_match = source_tree_digest.is_some_and(valid_sha256)
        && unified_diff_digest.is_some_and(valid_sha256)
        && Some(actual_source_tree_digest.as_str()) == source_tree_digest
        && unified_diff_digest == Some(actual_unified_diff_digest.as_str());
    let expires = claims.get("expires_at").and_then(serde_json::Value::as_i64);
    if !exact
        || !artifacts_bound
        || !artifact_digests_match
        || expires != Some(binding.expires_at)
        || verified.expires_at() != binding.expires_at
        || verified.signer_identity() != input.identity.reviewer_account_id
        || verified.verified_at() >= binding.expires_at
    {
        return Err(ReviewContextError::CandidateAuthorizationInvalid);
    }

    let artifacts = claims
        .get("artifacts")
        .and_then(serde_json::Value::as_array)
        .ok_or(ReviewContextError::CandidateAuthorizationInvalid)?;

    let verify_artifact = |artifact_type: &str,
                           artifact_id: &str,
                           content: &[u8],
                           expected_tree_sha: Option<&str>|
     -> Result<(), ReviewContextError> {
        if artifact_id.is_empty() {
            return Err(ReviewContextError::CandidateAuthorizationInvalid);
        }
        let mut matches = artifacts.iter().filter(|artifact| {
            artifact
                .get("artifact_type")
                .and_then(serde_json::Value::as_str)
                == Some(artifact_type)
        });
        let artifact = matches
            .next()
            .ok_or(ReviewContextError::CandidateAuthorizationInvalid)?;
        if matches.next().is_some()
            || artifact
                .get("artifact_id")
                .and_then(serde_json::Value::as_str)
                != Some(artifact_id)
            || artifact
                .get("digest_algorithm")
                .and_then(serde_json::Value::as_str)
                != Some("SHA-256")
            || artifact
                .get("content_digest")
                .and_then(serde_json::Value::as_str)
                != Some(crate::convergence::sha256(content).as_str())
            || expected_tree_sha.is_some_and(|expected| {
                artifact.get("tree_sha").and_then(serde_json::Value::as_str) != Some(expected)
            })
        {
            return Err(ReviewContextError::CandidateAuthorizationInvalid);
        }
        Ok(())
    };

    verify_artifact(
        "CANDIDATE_UNIFIED_DIFF",
        &input.diff.source_ref,
        input.diff.content.as_bytes(),
        None,
    )?;

    verify_artifact(
        "CANDIDATE_REPO_CONTEXT_SNAPSHOT",
        &repo_context.source_ref,
        repo_context.content.as_bytes(),
        Some(binding.tree_sha.as_str()),
    )?;

    Ok(())
}

fn validate_research_artifact_checks(
    checks: &[DeterministicCheck],
    repository: &str,
    base_sha: &str,
    head_sha: &str,
    scope: &ReviewerResearchScope,
) -> Result<(), ReviewContextError> {
    let mut research_checks = checks
        .iter()
        .filter(|check| check.kind == CheckKind::ResearchArtifact);
    let Some(check) = research_checks.next() else {
        return Ok(());
    };
    if research_checks.next().is_some() || check.trusted_executor || check.head_sha != head_sha {
        return Err(ReviewContextError::ResearchArtifactInvalid);
    }
    let gate: crate::loop_driver::ResearchGateArtifact = serde_json::from_str(&check.result)
        .map_err(|_| ReviewContextError::ResearchArtifactInvalid)?;
    let expected_scope = crate::loop_driver::research_scope_digest_from_parts(
        &scope.work_item_id,
        &scope.target_revision,
        &scope.approved_prompt_digest,
        &scope.allowed_paths,
        &scope.changed_paths,
    );
    let readiness = crate::loop_driver::validate_research_gate(
        Some(&gate),
        &scope.work_item_id,
        repository,
        base_sha,
        &expected_scope,
    )
    .map_err(|_| ReviewContextError::ResearchArtifactInvalid)?;
    let brief = gate
        .brief
        .as_ref()
        .ok_or(ReviewContextError::ResearchArtifactInvalid)?;
    if check.source_ref != format!("research:{}:{}", brief.work_item_id, brief.research_id)
        || readiness.brief_id.as_deref() != Some(brief.research_id.as_str())
    {
        return Err(ReviewContextError::ResearchArtifactInvalid);
    }
    Ok(())
}

/// Compatibility-only implementation retained for `tests/review_context.rs`.
/// Production callers must use `context::ContextCompiler` through the
/// authenticated `memory-stdio` v0.2 `compile_context` operation.
fn compile_context_unverified(
    input: ReviewContextInput,
    options: CompileOptions,
) -> Result<ReviewerContext, ReviewContextError> {
    // Preserve the established precedence: identity and isolation failures
    // must be returned before handoff, evidence, or budget processing.
    input.identity.validate()?;
    input.isolation.validate()?;

    verify_repository_handoff(&input)?;

    if !valid_git_sha(&input.base_sha) || !valid_git_sha(&input.head_sha) {
        return Err(ReviewContextError::InvalidGitSha);
    }

    if options.max_chars == 0 {
        return Err(ReviewContextError::ZeroBudget);
    }

    input.frozen_spec.validate()?;
    input.diff.validate()?;

    if input.frozen_spec.source != EvidenceSource::FrozenSpecification {
        return Err(ReviewContextError::UntrustedSource);
    }

    if input.diff.source != EvidenceSource::GitDiff
        || input.diff.base_sha.as_deref() != Some(input.base_sha.as_str())
        || input.diff.head_sha.as_deref() != Some(input.head_sha.as_str())
    {
        return Err(ReviewContextError::HeadShaMismatch);
    }

    let repo_context = input
        .repo_context
        .as_ref()
        .ok_or(ReviewContextError::MissingRepoContext)?;
    repo_context.validate_repo_context(&input.head_sha)?;

    let session_attestation = input
        .session_attestation
        .as_ref()
        .ok_or(ReviewContextError::UnverifiedSessionCreation)?;

    verify_reviewer_session_attestation(session_attestation, &input.head_sha)?;
    verify_attestation_identity(session_attestation, &input.identity)?;

    let research_scope = ReviewerResearchScope {
        work_item_id: input.work_item_id.clone(),
        target_revision: input.target_revision.clone(),
        approved_prompt_digest: input.approved_prompt_digest.clone(),
        allowed_paths: input.allowed_paths.clone(),
        changed_paths: input.changed_paths.clone(),
    };
    validate_research_artifact_checks(
        &input.checks,
        &input.repository_id,
        &input.base_sha,
        &input.head_sha,
        &research_scope,
    )?;

    for check in &input.checks {
        check.validate(&input.head_sha)?;
    }

    // An unknown author role is not equivalent to a non-reviewer role:
    // provenance cannot be established, so reject the input instead of
    // silently treating the record as ordinary filtered material.
    if input
        .records
        .iter()
        .any(|record| record.author_role == AuthorRole::Unknown)
    {
        return Err(ReviewContextError::UnverifiedAuthorRole);
    }

    // Deliberately retain the existing allow-list. AntiPattern records are
    // not reviewer findings and must not be admitted by this predicate.
    let mut findings: Vec<ContextRecord> = input
        .records
        .into_iter()
        .filter(ContextRecord::is_allowed_reviewer_finding)
        .filter(|record| !options.findings_open_only || record.state == Some(FindingState::Open))
        .collect();

    findings.sort_by(|left, right| left.record_id.cmp(&right.record_id));

    let mut anchors = input.anchors;

    for anchor in &anchors {
        anchor.validate(&input.base_sha, &input.head_sha)?;
    }

    anchors.sort_by(|left, right| left.anchor_id.cmp(&right.anchor_id));

    let mut checks = input.checks;
    checks.sort_by(|left, right| left.check_id.cmp(&right.check_id));

    let anchor_hash = stable_hash(&anchors)?;

    // Mandatory material is never truncated or displaced by findings.
    // RepoContext and the session attestation are mandatory budget entries.
    let mandatory = (
        &input.frozen_spec,
        &input.base_sha,
        &input.head_sha,
        &input.diff,
        repo_context,
        session_attestation,
        &checks,
        &anchors,
    );

    let mandatory_chars = serialized_chars(&mandatory)?;

    if mandatory_chars > options.max_chars {
        return Err(ReviewContextError::ContextTooLarge);
    }

    let mut used_chars = mandatory_chars;
    let mut accepted = Vec::new();
    let mut omitted = 0usize;

    for finding in findings {
        let size = serialized_chars(&finding)?;

        if used_chars.saturating_add(size) > options.max_chars {
            omitted += 1;
        } else {
            used_chars += size;
            accepted.push(finding);
        }
    }

    let mut context = ReviewerContext {
        schema_version: REVIEW_CONTEXT_SCHEMA_VERSION,
        compiler_version: "ma-review-context-v3".to_owned(),
        policy_version: REVIEWER_POLICY_VERSION.to_owned(),
        repository_id: input.repository_id,
        reviewer_account_id: input.identity.reviewer_account_id,
        reviewer_session_id: input.identity.reviewer_session_id,
        nr_001_disclosure: NR_001_DISCLOSURE.to_owned(),
        frozen_spec: input.frozen_spec,
        repo_context: repo_context.clone(),
        session_attestation: session_attestation.clone(),
        base_sha: input.base_sha.clone(),
        head_sha: input.head_sha.clone(),
        research_scope,
        diff: input.diff,
        checks,
        findings: accepted,
        anchors,
        budget: ContextBudget {
            max_chars: options.max_chars,
            used_chars,
            entries_returned: 0,
            entries_omitted: omitted,
        },
        anchors_metadata: ContextAnchors {
            base_sha: input.base_sha,
            head_sha: input.head_sha,
            anchor_set_hash: anchor_hash,
        },
        context_hash: String::new(),
    };

    context.budget.entries_returned = context.findings.len();
    context.context_hash = stable_hash(&context)?;

    Ok(context)
}

/// Returns true only when the two identities can represent separate sessions
/// and the caller supplied an explicit account-binding assertion.
pub fn independent_identity(identity: &ReviewIdentity) -> bool {
    identity.validate().is_ok()
}
