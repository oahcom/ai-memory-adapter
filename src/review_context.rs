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

mod compiler;
mod types;

use serde::{Deserialize, Serialize};

pub use crate::context::policy::REVIEWER_POLICY_VERSION;
pub use compiler::*;
pub use types::*;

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
    pub(crate) fn is_allowed_reviewer_finding(&self) -> bool {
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
