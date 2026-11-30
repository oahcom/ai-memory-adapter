//! Deterministic, role-aware compilation of typed engineering memory.
//!
//! Reviewer projection is deliberately performed before serialization and
//! budget accounting. Implementer-authored narrative and stale or unverified
//! execution artifacts can therefore never enter reviewer context.

use std::cmp::Ordering;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapter::{
    AdapterError, AdapterResult, DiffArtifactFields, CheckArtifactFields,
    ExactAnchorFields, MemoryStatus, OpenFindingFields, TypedMemoryFields,
    TypedMemoryKind, TypedMemoryRecord,
};

/// The consumer for which a context is compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompileRole {
    Implementer,
    Reviewer,
    Coordinator,
}

/// The storage query used by the compiler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryTypedForCompileRequest {
    pub work_item_id: String,
    pub role: CompileRole,
    pub anchor_sha: Option<String>,
}

/// The storage query result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryTypedForCompileResponse {
    pub records: Vec<TypedMemoryRecord>,
}

/// Storage abstraction required by the compiler.
///
/// Implementations must scope results to `work_item_id`. The compiler checks
/// that scope again and never relies on a concrete storage backend.
#[async_trait]
pub trait TypedMemoryStore: Send + Sync {
    async fn query_typed_for_compile(
        &self,
        request: QueryTypedForCompileRequest,
    ) -> AdapterResult<QueryTypedForCompileResponse>;
}

/// One memory admitted to the compiled projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledItem {
    pub memory_id: String,
    pub memory_type: TypedMemoryKind,
    pub schema_version: u32,
    pub content: TypedMemoryFields,
    pub content_hash: String,
}

/// Why a required memory or artifact could not be included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    NotFound,
    AnchorMismatch,
    InvalidArtifact,
    BudgetExceeded,
    NotDeterministic,
    NotAvailable,
}

/// A deterministic description of missing compilation evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingItem {
    pub kind: TypedMemoryKind,
    pub item_id: Option<String>,
    pub requirement: String,
    pub reason: MissingReason,
}

/// Result of compiling one work item's typed memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompiledContext {
    pub work_item_id: String,
    pub role: CompileRole,
    pub anchor_sha: Option<String>,
    pub items: Vec<CompiledItem>,
    pub complete: bool,
    pub missing_items: Vec<MissingItem>,
    pub included_chars: usize,
    pub budget_chars: usize,
}

#[derive(Debug, Clone)]
struct Candidate {
    item: CompiledItem,
    serialized: String,
}

impl Candidate {
    fn new(record: TypedMemoryRecord) -> AdapterResult<Self> {
        let item = CompiledItem {
            memory_id: record.memory_id,
            memory_type: record.memory_type,
            schema_version: record.schema_version,
            content: record.content,
            content_hash: record.content_hash,
        };
        let serialized = serde_json::to_string(&item)?;
        Ok(Self { item, serialized })
    }

    fn chars(&self) -> usize {
        self.serialized.chars().count()
    }
}

/// Compile a bounded, deterministic context for a work item.
///
/// Entries are admitted whole; no serialized entry is ever truncated.
/// `budget_chars` is measured in Unicode scalar values.
pub async fn compile(
    store: &dyn TypedMemoryStore,
    work_item_id: &str,
    role: CompileRole,
    budget_chars: usize,
) -> AdapterResult<CompiledContext> {
    compile_at_anchor(store, work_item_id, role, None, budget_chars).await
}

/// Compile against an explicitly selected immutable anchor.
pub async fn compile_at_anchor(
    store: &dyn TypedMemoryStore,
    work_item_id: &str,
    role: CompileRole,
    requested_anchor_sha: Option<&str>,
    budget_chars: usize,
) -> AdapterResult<CompiledContext> {
    if work_item_id.trim().is_empty() {
        return Err(AdapterError::Validation(
            "work_item_id must not be empty".into(),
        ));
    }

    if let Some(anchor) = requested_anchor_sha {
        if !is_git_sha(anchor) {
            return Err(AdapterError::Validation(
                "anchor_sha must be a canonical lowercase Git SHA".into(),
            ));
        }
    }

    let response = store
        .query_typed_for_compile(QueryTypedForCompileRequest {
            work_item_id: work_item_id.to_owned(),
            role,
            anchor_sha: requested_anchor_sha.map(str::to_owned),
        })
        .await?;

    let mut records = response.records;
    if records
        .iter()
        .any(|record| record.work_item_id != work_item_id)
    {
        return Err(AdapterError::Storage(
            "typed-memory store returned a record outside the requested work item".into(),
        ));
    }

    records.retain(is_active_record);

    // Establish the anchor before projecting any role-specific content.
    let exact_anchors: Vec<(String, ExactAnchorFields)> = records
        .iter()
        .filter_map(|record| match &record.content {
            TypedMemoryFields::ExactAnchor(fields) => {
                Some((record.memory_id.clone(), fields.clone()))
            }
            _ => None,
        })
        .filter(|(_, fields)| {
            requested_anchor_sha.map_or(true, |requested| fields.anchor_sha == requested)
        })
        .collect();

    let selected_anchor = select_anchor(&exact_anchors, requested_anchor_sha);
    let anchor_sha = selected_anchor
        .as_ref()
        .map(|(_, fields)| fields.anchor_sha.clone());

    let mut missing_items = Vec::new();

    if selected_anchor.is_none() {
        missing_items.push(MissingItem {
            kind: TypedMemoryKind::ExactAnchor,
            item_id: None,
            requirement: "A valid exact anchor for this work item is required".into(),
            reason: if requested_anchor_sha.is_some() {
                MissingReason::AnchorMismatch
            } else {
                MissingReason::NotFound
            },
        });
    }

    // Reviewer projection is applied to typed records before serialization.
    // No Attempt or AntiPattern payload can enter this candidate set.
    let mut projected: Vec<TypedMemoryRecord> = records
        .into_iter()
        .filter(|record| role_allows(role, record.memory_type))
        .filter(|record| {
            if record.memory_type == TypedMemoryKind::ExactAnchor {
                return selected_anchor
                    .as_ref()
                    .map_or(false, |(id, _)| record.memory_id == *id);
            }
            true
        })
        .collect();

    if role == CompileRole::Reviewer {
        validate_reviewer_evidence(
            &projected,
            selected_anchor.as_ref().map(|(_, fields)| fields),
            &mut missing_items,
        );
        projected.retain(|record| {
            reviewer_record_is_valid(
                record,
                selected_anchor.as_ref().map(|(_, fields)| fields),
            )
        });
    } else {
        validate_requested_anchor_evidence(
            &projected,
            selected_anchor.as_ref().map(|(_, fields)| fields),
            &mut missing_items,
        );
    }

    // Sorting is stable and independent of storage return order. The N80
    // record shape has no created_at or authority_class fields, so the
    // deterministic available tie-breakers are kind, content hash and ID.
    projected.sort_by(|left, right| {
        kind_rank(left.memory_type)
            .cmp(&kind_rank(right.memory_type))
            .then_with(|| left.content_hash.cmp(&right.content_hash))
            .then_with(|| left.memory_id.cmp(&right.memory_id))
    });

    let mut candidates = projected
        .into_iter()
        .map(Candidate::new)
        .collect::<AdapterResult<Vec<_>>>()?;

    candidates.sort_by(|left, right| {
        kind_rank(left.item.memory_type)
            .cmp(&kind_rank(right.item.memory_type))
            .then_with(|| left.item.content_hash.cmp(&right.item.content_hash))
            .then_with(|| left.item.memory_id.cmp(&right.item.memory_id))
    });

    let mut items = Vec::new();
    let mut included_chars = 0usize;

    for candidate in candidates {
        let required = candidate.chars();
        if required > budget_chars.saturating_sub(included_chars) {
            missing_items.push(MissingItem {
                kind: candidate.item.memory_type,
                item_id: Some(candidate.item.memory_id.clone()),
                requirement: "The complete serialized memory must fit the context budget"
                    .into(),
                reason: MissingReason::BudgetExceeded,
            });
            continue;
        }

        included_chars = included_chars.saturating_add(required);
        items.push(candidate.item);
    }

    // An exact anchor excluded by the budget cannot be treated as available.
    if selected_anchor.is_some()
        && !items.iter().any(|item| {
            item.memory_type == TypedMemoryKind::ExactAnchor
                && anchor_sha.as_deref().map_or(false, |sha| {
                    matches!(&item.content, TypedMemoryFields::ExactAnchor(fields)
                        if fields.anchor_sha == sha)
                })
        })
    {
        missing_items.push(MissingItem {
            kind: TypedMemoryKind::ExactAnchor,
            item_id: selected_anchor.as_ref().map(|(id, _)| id.clone()),
            requirement: "The selected exact anchor must be included in the compiled context"
                .into(),
            reason: MissingReason::BudgetExceeded,
        });
    }

    sort_missing_items(&mut missing_items);
    missing_items.dedup();

    let complete = missing_items.is_empty();

    Ok(CompiledContext {
        work_item_id: work_item_id.to_owned(),
        role,
        anchor_sha,
        items,
        complete,
        missing_items,
        included_chars,
        budget_chars,
    })
}

fn is_active_record(record: &TypedMemoryRecord) -> bool {
    serde_json::to_value(&record.status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .map_or(false, |status| status == "active")
}

fn role_allows(role: CompileRole, kind: TypedMemoryKind) -> bool {
    match role {
        CompileRole::Implementer => true,
        CompileRole::Reviewer => matches!(
            kind,
            TypedMemoryKind::Invariant
                | TypedMemoryKind::Ruling
                | TypedMemoryKind::OpenFinding
                | TypedMemoryKind::ExactAnchor
                | TypedMemoryKind::DiffArtifact
                | TypedMemoryKind::CheckArtifact
        ),
        CompileRole::Coordinator => true,
    }
}

fn select_anchor(
    anchors: &[(String, ExactAnchorFields)],
    requested: Option<&str>,
) -> Option<(String, ExactAnchorFields)> {
    let mut candidates: Vec<_> = anchors
        .iter()
        .filter(|(_, fields)| {
            is_git_sha(&fields.anchor_sha)
                && is_git_sha(&fields.base_sha)
                && is_git_sha(&fields.head_sha)
                && requested.map_or(true, |sha| fields.anchor_sha == sha)
        })
        .cloned()
        .collect();

    candidates.sort_by(|left, right| {
        right
            .1
            .checked_at
            .cmp(&left.1.checked_at)
            .then_with(|| left.0.cmp(&right.0))
    });

    candidates.into_iter().next()
}

fn validate_reviewer_evidence(
    records: &[TypedMemoryRecord],
    anchor: Option<&ExactAnchorFields>,
    missing: &mut Vec<MissingItem>,
) {
    let Some(anchor) = anchor else {
        return;
    };

    let valid_diffs: Vec<&DiffArtifactFields> = records
        .iter()
        .filter_map(|record| match &record.content {
            TypedMemoryFields::DiffArtifact(fields)
                if valid_diff(fields, &anchor.anchor_sha) =>
            {
                Some(fields)
            }
            _ => None,
        })
        .collect();

    if valid_diffs.is_empty() {
        let invalid = records.iter().find(|record| {
            record.memory_type == TypedMemoryKind::DiffArtifact
        });
        missing.push(MissingItem {
            kind: TypedMemoryKind::DiffArtifact,
            item_id: invalid.map(|record| record.memory_id.clone()),
            requirement: "A valid immutable diff artifact bound to the selected anchor is required"
                .into(),
            reason: if invalid.is_some() {
                MissingReason::InvalidArtifact
            } else {
                MissingReason::NotFound
            },
        });
    }

    let valid_check = records.iter().any(|record| {
        matches!(
            &record.content,
            TypedMemoryFields::CheckArtifact(fields)
                if valid_check_artifact(fields, &anchor.anchor_sha, &valid_diffs)
        )
    });

    if !valid_check {
        let invalid = records.iter().find(|record| {
            record.memory_type == TypedMemoryKind::CheckArtifact
        });
        missing.push(MissingItem {
            kind: TypedMemoryKind::CheckArtifact,
            item_id: invalid.map(|record| record.memory_id.clone()),
            requirement: "At least one deterministic check bound to the selected diff and anchor is required"
                .into(),
            reason: if invalid.is_some() {
                MissingReason::NotDeterministic
            } else {
                MissingReason::NotFound
            },
        });
    }

    if !records.iter().any(|record| {
        matches!(
            record.content,
            TypedMemoryFields::Invariant(_) | TypedMemoryFields::Ruling(_)
        )
    }) {
        missing.push(MissingItem {
            kind: TypedMemoryKind::Invariant,
            item_id: None,
            requirement: "Frozen specification or approved ruling records are required"
                .into(),
            reason: MissingReason::NotFound,
        });
    }
}

fn validate_requested_anchor_evidence(
    records: &[TypedMemoryRecord],
    anchor: Option<&ExactAnchorFields>,
    missing: &mut Vec<MissingItem>,
) {
    let Some(anchor) = anchor else {
        return;
    };

    for record in records {
        match &record.content {
            TypedMemoryFields::DiffArtifact(fields)
                if !valid_diff(fields, &anchor.anchor_sha) =>
            {
                missing.push(MissingItem {
                    kind: TypedMemoryKind::DiffArtifact,
                    item_id: Some(record.memory_id.clone()),
                    requirement: "Diff artifact must match the selected exact anchor".into(),
                    reason: MissingReason::AnchorMismatch,
                });
            }
            TypedMemoryFields::CheckArtifact(fields)
                if !valid_check_artifact(fields, &anchor.anchor_sha, &[]) =>
            {
                missing.push(MissingItem {
                    kind: TypedMemoryKind::CheckArtifact,
                    item_id: Some(record.memory_id.clone()),
                    requirement: "Check artifact must match the selected exact anchor".into(),
                    reason: MissingReason::AnchorMismatch,
                });
            }
            _ => {}
        }
    }
}

fn reviewer_record_is_valid(
    record: &TypedMemoryRecord,
    anchor: Option<&ExactAnchorFields>,
) -> bool {
    match &record.content {
        TypedMemoryFields::Invariant(_) | TypedMemoryFields::Ruling(_) => true,
        TypedMemoryFields::OpenFinding(fields) => finding_is_open(fields),
        TypedMemoryFields::ExactAnchor(fields) => {
            anchor.map_or(false, |selected| fields.anchor_sha == selected.anchor_sha)
        }
        TypedMemoryFields::DiffArtifact(fields) => {
            anchor.map_or(false, |selected| valid_diff(fields, &selected.anchor_sha))
        }
        TypedMemoryFields::CheckArtifact(fields) => {
            let Some(selected) = anchor else {
                return false;
            };
            let diffs: Vec<DiffArtifactFields> = Vec::new();
            valid_check_artifact(fields, &selected.anchor_sha, &diffs)
                || (is_valid_check_shape(fields)
                    && fields.anchor_sha == selected.anchor_sha
                    && is_git_sha(&fields.subject_sha))
        }
        TypedMemoryFields::Attempt(_) | TypedMemoryFields::AntiPattern(_) => false,
    }
}

fn finding_is_open(fields: &OpenFindingFields) -> bool {
    fields.resolved_at.is_none()
        && fields
            .resolution
            .as_ref()
            .map_or(true, |resolution| resolution.trim().is_empty())
}

fn valid_diff(fields: &DiffArtifactFields, anchor_sha: &str) -> bool {
    fields.anchor_sha == anchor_sha
        && is_git_sha(&fields.base_sha)
        && is_git_sha(&fields.head_sha)
        && is_git_sha(&fields.anchor_sha)
        && is_sha256(&fields.diff_sha256)
        && !fields.artifact_id.trim().is_empty()
        && !fields.work_item_id.trim().is_empty()
        && !fields.diff_ref.trim().is_empty()
        && !fields.generated_by.trim().is_empty()
        && fields.generated_at.timezone().to_string() == "UTC"
}

fn valid_check_artifact(
    fields: &CheckArtifactFields,
    anchor_sha: &str,
    diffs: &[&DiffArtifactFields],
) -> bool {
    is_valid_check_shape(fields)
        && fields.anchor_sha == anchor_sha
        && is_git_sha(&fields.subject_sha)
        && diffs.iter().any(|diff| diff.head_sha == fields.subject_sha)
}

fn is_valid_check_shape(fields: &CheckArtifactFields) -> bool {
    let result_name = serde_json::to_value(&fields.result)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned));

    let exit_matches = match result_name.as_deref() {
        Some("passed") => fields.exit_code == 0,
        Some("failed") => fields.exit_code != 0,
        Some("skipped") | Some("error") => true,
        _ => false,
    };

    exit_matches
        && is_git_sha(&fields.anchor_sha)
        && is_git_sha(&fields.subject_sha)
        && is_sha256(&fields.command_digest)
        && is_sha256(&fields.log_sha256)
        && !fields.artifact_id.trim().is_empty()
        && !fields.work_item_id.trim().is_empty()
        && !fields.check_id.trim().is_empty()
        && !fields.log_ref.trim().is_empty()
        && !fields.generated_by.trim().is_empty()
        && fields.generated_at.timezone().to_string() == "UTC"
        && matches!(result_name.as_deref(), Some("passed"))
}

fn is_git_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn kind_rank(kind: TypedMemoryKind) -> u8 {
    match kind {
        TypedMemoryKind::Invariant => 0,
        TypedMemoryKind::Ruling => 1,
        TypedMemoryKind::OpenFinding => 2,
        TypedMemoryKind::ExactAnchor => 3,
        TypedMemoryKind::DiffArtifact => 4,
        TypedMemoryKind::CheckArtifact => 5,
        TypedMemoryKind::AntiPattern => 6,
        TypedMemoryKind::Attempt => 7,
    }
}

fn missing_kind_rank(kind: TypedMemoryKind) -> u8 {
    kind_rank(kind)
}

fn missing_reason_rank(reason: MissingReason) -> u8 {
    match reason {
        MissingReason::NotFound => 0,
        MissingReason::AnchorMismatch => 1,
        MissingReason::InvalidArtifact => 2,
        MissingReason::BudgetExceeded => 3,
        MissingReason::NotDeterministic => 4,
        MissingReason::NotAvailable => 5,
    }
}

fn sort_missing_items(items: &mut [MissingItem]) {
    items.sort_by(|left, right| {
        missing_kind_rank(left.kind)
            .cmp(&missing_kind_rank(right.kind))
            .then_with(|| left.item_id.cmp(&right.item_id))
            .then_with(|| missing_reason_rank(left.reason).cmp(&missing_reason_rank(right.reason)))
            .then_with(|| left.requirement.as_bytes().cmp(right.requirement.as_bytes()))
    });
}

#[allow(dead_code)]
fn _status_type_is_part_of_the_public_record_contract(_: &MemoryStatus) {}

#[allow(dead_code)]
fn _stable_ordering(left: Ordering, right: Ordering) -> Ordering {
    left.then(right)
}
