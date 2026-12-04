//! Structured, head-bound independent review verdicts.
//!
//! A verdict is evidence for the pre-merge review gate, not a merge or
//! publish authorization. Post-merge convergence is evaluated separately
//! from an observed MergeReceipt and merge-commit-bound check runs.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::loop_closure::MergeReceipt;
use crate::loop_driver::AllowedAction;
use crate::review_context::{
    valid_git_sha, verify_context_hash, DeterministicCheck, ReviewerContext,
};

pub const REVIEW_VERDICT_SCHEMA_VERSION: u64 = 3;

/// AP checklist items whose answers must be backed by deterministic checks.
/// The corresponding check ID is `anti-patterns/<question-id>`.
const MACHINE_QUESTIONS: &[&str] = &[
    "AP1-Q1", "AP1-Q3", "AP1-Q4", "AP1-Q5", "AP2-Q1", "AP2-Q2", "AP3-Q1", "AP3-Q2", "AP4-Q1",
    "AP5-Q1", "AP5-Q2", "AP5-Q3", "AP5-Q4", "AP5-Q5",
];

/// AP checklist items that require a human review explanation.
const HUMAN_QUESTIONS: &[&str] = &[
    "AP1-Q2", "AP1-Q6", "AP2-Q3", "AP2-Q4", "AP2-Q5", "AP3-Q3", "AP3-Q4", "AP3-Q5", "AP4-Q2",
    "AP4-Q3", "AP4-Q4", "AP5-Q6",
];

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

/// One explicit answer to an anti-pattern checklist question.
///
/// Machine-checkable questions require `deterministic_check` and
/// `evidence_ref`. Human questions require a nonempty `reason`.
///
/// `answer` records the disposition (for example, `PASS`, `FAIL`, or
/// `NOT_APPLICABLE`); it is not a substitute for the required evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AntiPatternAnswer {
    pub question_id: String,
    pub answer: String,
    pub evidence_ref: Option<String>,
    pub reason: Option<String>,
    pub deterministic_check: Option<DeterministicCheck>,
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
    pub anti_pattern_answers: Vec<AntiPatternAnswer>,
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
    #[error("anti-pattern checklist evidence is incomplete")]
    IncompleteAntiPatternEvidence,
    #[error("incomplete anti-pattern answer reason must name every missing question ID")]
    MissingAntiPatternAnswer,
    #[error("anti-pattern answer is invalid or contains an unknown question ID")]
    InvalidAntiPatternAnswer,
    #[error("review context is missing its WorkItem-bound research artifact")]
    ResearchEvidenceMissing,
    #[error("research artifact is stale, blocked, conflicted, or invalid")]
    ResearchEvidenceInvalid,
    #[error("research acceptance criteria lack independent review evidence")]
    ResearchIndependentEvidenceMissing,
}

impl ReviewVerdict {
    /// Validates the verdict's schema, identity, checklist, and evidence
    /// invariants without requiring a separate repository context.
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

        self.validate_anti_pattern_answers()?;

        // Preserve the existing evidence-reference invariants:
        // every reference is bound to this exact head and context hash.
        for evidence in &self.evidence_refs {
            if evidence.evidence_id.trim().is_empty()
                || evidence.source_ref.trim().is_empty()
                || evidence.context_hash != self.context_hash
                || evidence.head_sha != self.reviewed_head_sha
            {
                return Err(ReviewVerdictError::InvalidEvidenceReference);
            }
        }

        // Preserve the existing finding invariant: every finding evidence
        // ID must refer to an evidence ID in this verdict.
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

    fn validate_anti_pattern_answers(&self) -> Result<(), ReviewVerdictError> {
        let mut seen = Vec::with_capacity(self.anti_pattern_answers.len());

        for answer in &self.anti_pattern_answers {
            let question_id = answer.question_id.as_str();

            if !MACHINE_QUESTIONS.contains(&question_id) && !HUMAN_QUESTIONS.contains(&question_id)
            {
                return Err(ReviewVerdictError::InvalidAntiPatternAnswer);
            }

            if seen.contains(&question_id) {
                return Err(ReviewVerdictError::InvalidAntiPatternAnswer);
            }

            if answer.answer.trim().is_empty() {
                return Err(ReviewVerdictError::InvalidAntiPatternAnswer);
            }

            seen.push(question_id);
        }

        let mut missing = Vec::new();

        for question_id in MACHINE_QUESTIONS {
            let matching = self
                .anti_pattern_answers
                .iter()
                .find(|answer| answer.question_id == *question_id);

            match matching {
                Some(answer) => {
                    let expected_check_id = format!("ap-checker-v5/{question_id}");
                    let check_is_valid = answer
                        .deterministic_check
                        .as_ref()
                        .map(|check| {
                            check.check_id == expected_check_id
                                && !check.command.trim().is_empty()
                                && !check.result.trim().is_empty()
                                && !check.source_ref.trim().is_empty()
                                && check.head_sha == self.reviewed_head_sha
                                && check.trusted_executor
                                && check.completed
                        })
                        .unwrap_or(false);

                    let evidence_ref_is_valid = answer
                        .evidence_ref
                        .as_deref()
                        .map(|reference| !reference.trim().is_empty())
                        .unwrap_or(false);

                    if !check_is_valid || !evidence_ref_is_valid {
                        missing.push((*question_id).to_owned());
                    }
                }
                None => missing.push((*question_id).to_owned()),
            }
        }

        for question_id in HUMAN_QUESTIONS {
            let matching = self
                .anti_pattern_answers
                .iter()
                .find(|answer| answer.question_id == *question_id);

            match matching {
                Some(answer)
                    if answer
                        .reason
                        .as_deref()
                        .map(|reason| !reason.trim().is_empty())
                        .unwrap_or(false) => {}
                _ => missing.push((*question_id).to_owned()),
            }
        }

        if missing.is_empty() {
            return Ok(());
        }

        match self.status {
            VerdictStatus::Complete => Err(ReviewVerdictError::IncompleteAntiPatternEvidence),
            VerdictStatus::Incomplete | VerdictStatus::NotIndependent => {
                let reason = self.reason.as_deref().unwrap_or("");

                if missing
                    .iter()
                    .all(|question_id| reason.contains(question_id))
                {
                    Ok(())
                } else {
                    Err(ReviewVerdictError::MissingAntiPatternAnswer)
                }
            }
        }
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

        // Research material is carried as an explicitly untrusted claim in
        // the existing v3 check channel. It is never promoted to trusted
        // executor evidence; the Reviewer validates it independently.
        let mut research_checks = context
            .checks
            .iter()
            .filter(|check| check.kind == crate::review_context::CheckKind::ResearchArtifact);
        if let Some(research_check) = research_checks.next() {
            if research_checks.next().is_some()
                || research_check.trusted_executor
                || !research_check.completed
                || research_check.head_sha != current_head_sha
            {
                return Err(ReviewVerdictError::ResearchEvidenceInvalid);
            }
            let gate: crate::loop_driver::ResearchGateArtifact =
                serde_json::from_str(&research_check.result)
                    .map_err(|_| ReviewVerdictError::ResearchEvidenceInvalid)?;
            let brief = gate
                .brief
                .as_ref()
                .ok_or(ReviewVerdictError::ResearchEvidenceInvalid)?;
            let mut binding = research_check.source_ref.split(':');
            if binding.next() != Some("research")
                || binding.next() != Some(brief.work_item_id.as_str())
                || binding.next() != Some(brief.research_id.as_str())
                || binding.next().is_some()
            {
                return Err(ReviewVerdictError::ResearchEvidenceInvalid);
            }
            let expected_scope = crate::loop_driver::research_scope_digest_from_parts(
                &context.research_scope.work_item_id,
                &context.research_scope.target_revision,
                &context.research_scope.approved_prompt_digest,
                &context.research_scope.allowed_paths,
                &context.research_scope.changed_paths,
            );
            let readiness = crate::loop_driver::validate_research_gate(
                Some(&gate),
                &context.research_scope.work_item_id,
                &context.repository_id,
                current_base_sha,
                &expected_scope,
            )
            .map_err(|_| ReviewVerdictError::ResearchEvidenceInvalid)?;
            if readiness.decision.classification
                == crate::loop_driver::ResearchClassification::DeepResearch
            {
                let dossier = gate
                    .dossier
                    .as_ref()
                    .ok_or(ReviewVerdictError::ResearchEvidenceInvalid)?;
                let independently_visible = |source_ref: &str| {
                    context.frozen_spec.source_ref == source_ref
                        || context.repo_context.source_ref == source_ref
                        || context.diff.source_ref == source_ref
                        || context.checks.iter().any(|check| {
                            check.kind != crate::review_context::CheckKind::ResearchArtifact
                                && check.trusted_executor
                                && check.completed
                                && check.head_sha == current_head_sha
                                && check.source_ref == source_ref
                        })
                };
                let mut mandatory_evidence = dossier
                    .evidence
                    .iter()
                    .filter(|evidence| evidence.mandatory)
                    .collect::<Vec<_>>();
                for applicability in [
                    &dossier.database_invariants,
                    &dossier.cross_repository_compatibility,
                    &dossier.frozen_contract_compatibility,
                ] {
                    if let crate::loop_driver::ResearchApplicability::Applicable { evidence } =
                        applicability
                    {
                        mandatory_evidence.extend(evidence.iter().filter(|item| item.mandatory));
                    }
                }
                if mandatory_evidence
                    .iter()
                    .any(|evidence| !independently_visible(&evidence.source_ref))
                    || dossier.symbols.iter().any(|symbol| {
                        !context
                            .repo_context
                            .content
                            .contains(&symbol.definition_ref)
                            || symbol
                                .caller_refs
                                .iter()
                                .any(|caller| !context.repo_context.content.contains(caller))
                    })
                {
                    return Err(ReviewVerdictError::ResearchIndependentEvidenceMissing);
                }
                if self.evidence_refs.len() < dossier.acceptance_criteria.len()
                    || dossier.acceptance_criteria.iter().any(|criterion| {
                        criterion.evidence_refs.iter().any(|evidence_id| {
                            let Some(source_ref) = dossier
                                .evidence
                                .iter()
                                .find(|evidence| evidence.evidence_id == *evidence_id)
                                .map(|evidence| evidence.source_ref.as_str())
                            else {
                                return true;
                            };
                            !independently_visible(source_ref)
                                || !self.evidence_refs.iter().any(|evidence| {
                                    evidence.source_ref == source_ref
                                        && evidence.head_sha == current_head_sha
                                        && evidence.context_hash == context.context_hash
                                })
                        })
                    })
                    || self
                        .evidence_refs
                        .iter()
                        .any(|evidence| !independently_visible(&evidence.source_ref))
                {
                    return Err(ReviewVerdictError::ResearchIndependentEvidenceMissing);
                }
            }
        }

        // A machine checklist answer is accepted only if its exact check
        // also appears in the compiled, head-bound reviewer context.
        for answer in &self.anti_pattern_answers {
            if MACHINE_QUESTIONS.contains(&answer.question_id.as_str()) {
                let supplied_check = answer
                    .deterministic_check
                    .as_ref()
                    .ok_or(ReviewVerdictError::IncompleteAntiPatternEvidence)?;

                if !context.checks.iter().any(|check| check == supplied_check) {
                    return Err(ReviewVerdictError::IncompleteAntiPatternEvidence);
                }
            }
        }

        // The aggregate report is mandatory evidence, independent of the
        // per-question machine checks. It must be trusted and bound to the
        // exact head being reviewed.
        let mut report_checks = context
            .checks
            .iter()
            .filter(|check| check.check_id == "ap-checker-v5/report");

        let report = report_checks
            .next()
            .ok_or(ReviewVerdictError::IncompleteAntiPatternEvidence)?;

        if report_checks.next().is_some()
            || report.head_sha != current_head_sha
            || !report.trusted_executor
            || !report.completed
        {
            return Err(ReviewVerdictError::IncompleteAntiPatternEvidence);
        }

        let report_json: serde_json::Value = serde_json::from_str(&report.result)
            .map_err(|_| ReviewVerdictError::IncompleteAntiPatternEvidence)?;

        if report_json
            .get("schema")
            .and_then(serde_json::Value::as_str)
            != Some("anti-pattern-checker-v5")
            || report_json
                .get("total_findings")
                .and_then(serde_json::Value::as_u64)
                .is_none()
            || report_json
                .get("truncated")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
        {
            return Err(ReviewVerdictError::IncompleteAntiPatternEvidence);
        }

        let findings = report_json
            .get("findings")
            .and_then(serde_json::Value::as_array)
            .ok_or(ReviewVerdictError::IncompleteAntiPatternEvidence)?;

        // The checker schema identifies a rule in the suffix of finding.id:
        // "<class>/<rule>". The source path is finding.file.
        let finding_matches = |finding: &serde_json::Value, rule: &str, file: &str| {
            let finding_id = finding.get("id").and_then(serde_json::Value::as_str);
            let finding_file = finding.get("file").and_then(serde_json::Value::as_str);

            let finding_rule = finding_id
                .and_then(|id| id.split_once('/'))
                .map(|(_, rule_name)| rule_name);

            finding_rule == Some(rule) && finding_file == Some(file)
        };

        let has_baseline = |rule: &str, file: &str| {
            findings
                .iter()
                .any(|finding| finding_matches(finding, rule, file))
        };

        let must_not_constraint_count = findings
            .iter()
            .filter(|finding| {
                finding_matches(finding, "must-not-constraint", "src/storage/sqlite.rs")
            })
            .count();

        if !has_baseline("dead-const", "src/convergence.rs")
            || !has_baseline("dead-enum-variant", "src/review_context.rs")
            || !has_baseline("dead-migration-path", "scripts/workitem_scheduler.py")
            || must_not_constraint_count < 2
        {
            return Err(ReviewVerdictError::IncompleteAntiPatternEvidence);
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

    /// Pre-merge eligibility only.
    ///
    /// This deliberately does not inspect post-merge evidence. A completed
    /// approval can satisfy the review gate before a merge commit exists.
    /// Publication and post-merge convergence remain separate operations.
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
        // Check the version before deserializing the expanded v3 structure.
        // This ensures older verdicts fail as UnsupportedSchema rather than
        // being silently upgraded with defaulted checklist fields.
        let envelope: serde_json::Value =
            serde_json::from_str(value).map_err(|_| ReviewVerdictError::SerializationFailed)?;

        let schema_version = envelope
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .ok_or(ReviewVerdictError::UnsupportedSchema)?;

        if schema_version != REVIEW_VERDICT_SCHEMA_VERSION {
            return Err(ReviewVerdictError::UnsupportedSchema);
        }

        let verdict: Self = serde_json::from_value(envelope)
            .map_err(|_| ReviewVerdictError::SerializationFailed)?;

        verdict.validate()?;
        Ok(verdict)
    }
}

/// Observed post-merge convergence evidence.
///
/// `merge_receipt` reuses the authoritative `crate::loop_closure::MergeReceipt`
/// type directly. It is not mirrored or reinterpreted into a second receipt
/// schema. `merge_commit_check_runs` must be bound to the merge commit SHA,
/// not merely to the pre-merge pull-request head.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PostMergeEvidence {
    pub merge_receipt: MergeReceipt,
    pub merge_commit_sha: Option<String>,
    pub merge_commit_check_runs: Vec<DeterministicCheck>,
    pub rebase_integrity_new_head: Option<String>,
    pub reviewed_head_sha: String,
    pub context_hash: String,
    pub observed_target_head_sha: String,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PostMergeEvidenceError {
    #[error("post-merge evidence is missing")]
    EvidenceMissing,
    #[error("verdict is not a complete approval")]
    VerdictNotApproved,
    #[error("post-merge evidence reviewed head does not match the verdict")]
    ReviewedHeadMismatch,
    #[error("post-merge evidence context hash does not match the verdict")]
    ContextHashMismatch,
    #[error("merge commit SHA is missing or invalid")]
    MergeCommitShaMissing,
    #[error("merge receipt does not confirm that the merge commit exists")]
    MergeCommitNotObserved,
    #[error("merge receipt commit SHA does not match post-merge evidence")]
    MergeCommitShaMismatch,
    #[error("merge commit tree evidence is missing")]
    MergeCommitTreeMissing,
    #[error("merge commit tree does not match the expected head tree")]
    MergeCommitTreeMismatch,
    #[error("merge receipt target branch binding is inconsistent")]
    TargetBranchMismatch,
    #[error("target branch does not contain the merge commit")]
    TargetBranchDoesNotContainMerge,
    #[error("merge receipt does not report completed CI")]
    MergeCiIncomplete,
    #[error("merge receipt reports failed CI")]
    MergeCiFailed,
    #[error("merge-commit check runs are missing")]
    MergeCommitCheckRunsMissing,
    #[error("merge-commit check run is untrusted or incomplete")]
    MergeCommitCheckRunUntrusted,
    #[error("merge-commit check run is not bound to the merge commit SHA")]
    MergeCommitCheckRunHeadMismatch,
    #[error("rebase-integrity new_head is missing")]
    RebaseIntegrityHeadMissing,
    #[error("rebase-integrity new_head does not match the observed target head")]
    RebaseIntegrityHeadMismatch,
    #[error("observed target head does not match the merge commit")]
    ObservedTargetHeadMismatch,
    #[error("merge receipt timestamp evidence is invalid")]
    InvalidMergeTimestamp,
    #[error("merge receipt contains an invalid Git SHA")]
    InvalidGitSha,
}

/// Determines whether an already approved review has converged after merge.
///
/// The function is deliberately separate from `ReviewVerdict::merge_gate_eligible`.
/// `None` and incomplete evidence are explicit errors, never implicit success.
pub fn post_merge_convergence_eligible(
    evidence: Option<&PostMergeEvidence>,
    verdict: &ReviewVerdict,
) -> Result<(), PostMergeEvidenceError> {
    let evidence = evidence.ok_or(PostMergeEvidenceError::EvidenceMissing)?;

    if verdict.schema_version != REVIEW_VERDICT_SCHEMA_VERSION
        || verdict.status != VerdictStatus::Complete
        || verdict.verdict != Some(HopVerdict::Approve)
        || verdict.validate().is_err()
    {
        return Err(PostMergeEvidenceError::VerdictNotApproved);
    }

    if evidence.reviewed_head_sha != verdict.reviewed_head_sha
        || evidence.merge_receipt.observed_head_sha != verdict.reviewed_head_sha
    {
        return Err(PostMergeEvidenceError::ReviewedHeadMismatch);
    }

    if evidence.context_hash != verdict.context_hash {
        return Err(PostMergeEvidenceError::ContextHashMismatch);
    }

    let merge_commit_sha = evidence
        .merge_commit_sha
        .as_deref()
        .ok_or(PostMergeEvidenceError::MergeCommitShaMissing)?;

    if !valid_git_sha(merge_commit_sha) {
        return Err(PostMergeEvidenceError::InvalidGitSha);
    }

    if !evidence.merge_receipt.merge_commit_exists {
        return Err(PostMergeEvidenceError::MergeCommitNotObserved);
    }

    if evidence.merge_receipt.merge_commit_sha.as_deref() != Some(merge_commit_sha) {
        return Err(PostMergeEvidenceError::MergeCommitShaMismatch);
    }

    let merge_tree_sha = evidence
        .merge_receipt
        .merge_commit_tree_sha
        .as_deref()
        .ok_or(PostMergeEvidenceError::MergeCommitTreeMissing)?;

    if !valid_git_sha(merge_tree_sha)
        || !valid_git_sha(&evidence.merge_receipt.expected_head_tree_sha)
    {
        return Err(PostMergeEvidenceError::InvalidGitSha);
    }

    if merge_tree_sha != evidence.merge_receipt.expected_head_tree_sha {
        return Err(PostMergeEvidenceError::MergeCommitTreeMismatch);
    }

    if evidence.merge_receipt.base_ref.trim().is_empty()
        || evidence
            .merge_receipt
            .expected_target_branch
            .trim()
            .is_empty()
        || evidence.merge_receipt.base_ref != evidence.merge_receipt.expected_target_branch
    {
        return Err(PostMergeEvidenceError::TargetBranchMismatch);
    }

    if !evidence.merge_receipt.target_branch_contains_merge {
        return Err(PostMergeEvidenceError::TargetBranchDoesNotContainMerge);
    }

    if !evidence.merge_receipt.ci_completed {
        return Err(PostMergeEvidenceError::MergeCiIncomplete);
    }

    if !evidence.merge_receipt.ci_success {
        return Err(PostMergeEvidenceError::MergeCiFailed);
    }

    if evidence.merge_commit_check_runs.is_empty() {
        return Err(PostMergeEvidenceError::MergeCommitCheckRunsMissing);
    }

    for check in &evidence.merge_commit_check_runs {
        if check.check_id.trim().is_empty()
            || check.command.trim().is_empty()
            || check.result.trim().is_empty()
            || check.source_ref.trim().is_empty()
            || !check.trusted_executor
            || !check.completed
        {
            return Err(PostMergeEvidenceError::MergeCommitCheckRunUntrusted);
        }

        if check.head_sha != merge_commit_sha {
            return Err(PostMergeEvidenceError::MergeCommitCheckRunHeadMismatch);
        }
    }

    let rebase_integrity_new_head = evidence
        .rebase_integrity_new_head
        .as_deref()
        .ok_or(PostMergeEvidenceError::RebaseIntegrityHeadMissing)?;

    if !valid_git_sha(rebase_integrity_new_head) {
        return Err(PostMergeEvidenceError::InvalidGitSha);
    }

    if rebase_integrity_new_head != evidence.observed_target_head_sha {
        return Err(PostMergeEvidenceError::RebaseIntegrityHeadMismatch);
    }

    if evidence.observed_target_head_sha != merge_commit_sha {
        return Err(PostMergeEvidenceError::ObservedTargetHeadMismatch);
    }

    if evidence.merge_receipt.merged_at_utc_unix_seconds.is_none()
        || evidence
            .merge_receipt
            .merged_at_utc_unix_seconds
            .map(|timestamp| timestamp < 0)
            .unwrap_or(true)
    {
        return Err(PostMergeEvidenceError::InvalidMergeTimestamp);
    }

    if evidence
        .merge_receipt
        .previous_merged_at_utc_unix_seconds
        .map(|previous| {
            previous < 0
                || evidence
                    .merge_receipt
                    .merged_at_utc_unix_seconds
                    .map(|merged| previous >= merged)
                    .unwrap_or(true)
        })
        .unwrap_or(false)
    {
        return Err(PostMergeEvidenceError::InvalidMergeTimestamp);
    }

    Ok(())
}

pub fn verdict_is_invalidated_by_head_sha_drift(
    verdict: &ReviewVerdict,
    current_head_sha: &str,
) -> bool {
    !verdict.is_valid_for_head(current_head_sha)
}
