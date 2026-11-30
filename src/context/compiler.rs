//! Deterministic role-aware compiler for v0.2 typed context.

use async_trait::async_trait;
use uuid::Uuid;

use crate::adapter::{
    error::{AdapterError, AdapterResult},
    typed::{
        CompileContextRequest, CompileContextResult, CompileRole, CompiledContextEntry,
        CompiledContextItem, CompiledFindingEntry, ContextBudgetReport, ContextPriority,
        Finding, FindingStatus, TruncationReason, TypedMemoryRecord,
    },
};
use crate::storage::typed_sqlite::TypedSqliteStorage;

#[async_trait]
pub trait TypedContextSource: Send + Sync {
    async fn get_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
    ) -> AdapterResult<crate::adapter::typed::ExactAnchor>;

    async fn list_records_for_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
        role: CompileRole,
    ) -> AdapterResult<Vec<TypedMemoryRecord>>;

    async fn list_findings_for_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
    ) -> AdapterResult<Vec<Finding>>;
}

#[async_trait]
impl TypedContextSource for TypedSqliteStorage {
    async fn get_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
    ) -> AdapterResult<crate::adapter::typed::ExactAnchor> {
        TypedSqliteStorage::get_anchor(self, work_item_id, anchor_id).await
    }

    async fn list_records_for_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
        role: CompileRole,
    ) -> AdapterResult<Vec<TypedMemoryRecord>> {
        TypedSqliteStorage::list_records_for_anchor(self, work_item_id, anchor_id, role).await
    }

    async fn list_findings_for_anchor(
        &self,
        work_item_id: &str,
        anchor_id: Uuid,
    ) -> AdapterResult<Vec<Finding>> {
        TypedSqliteStorage::list_findings_for_anchor(self, work_item_id, anchor_id).await
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    priority: ContextPriority,
    stable_id: String,
    item: CompiledContextItem,
}

pub async fn compile_context(
    source: &dyn TypedContextSource,
    request: &CompileContextRequest,
) -> AdapterResult<CompileContextResult> {
    request.validate()?;

    let anchor = source
        .get_anchor(&request.work_item_id, request.anchor_id)
        .await?;

    if anchor.work_item_id != request.work_item_id || anchor.anchor_id != request.anchor_id {
        return Err(AdapterError::Validation(
            "ExactAnchor does not match requested WorkItem and anchor_id".into(),
        ));
    }

    let records = source
        .list_records_for_anchor(
            &request.work_item_id,
            request.anchor_id,
            request.role,
        )
        .await?;

    let mut candidates = Vec::new();

    for record in records {
        if record.work_item_id != request.work_item_id || record.anchor_id != request.anchor_id {
            return Err(AdapterError::Storage(
                "typed source returned a record outside requested scope".into(),
            ));
        }
        // `session_id` on the request identifies the compiling session; it is
        // not a filter. A reviewer session must still see the frozen spec that
        // an implementer session wrote under the same WorkItem and anchor.

        // Role filtering is repeated here even though storage also filters.
        // conservative: the compiler is the final trust boundary.
        if record.validate_for_role(request.role).is_err() {
            continue;
        }

        let priority = ContextPriority::for_record(record.record_type, request.role)?;
        let stable_id = record.record_id.to_string();
        candidates.push(Candidate {
            priority,
            stable_id,
            item: CompiledContextItem::Record(CompiledContextEntry {
                record_id: record.record_id,
                record_type: record.record_type,
                source_ref: record.source_ref,
                content: record.content,
                structured_data: record.structured_data,
                provenance: record.provenance,
            }),
        });
    }

    if request.role == CompileRole::Implementer {
        let findings = source
            .list_findings_for_anchor(&request.work_item_id, request.anchor_id)
            .await?;

        for finding in findings {
            if finding.work_item_id != request.work_item_id
                || finding.anchor_id != request.anchor_id
            {
                return Err(AdapterError::Storage(
                    "typed source returned a Finding outside requested scope".into(),
                ));
            }
            finding.validate()?;

            let priority = match finding.status {
                FindingStatus::Open => ContextPriority::OpenFinding,
                FindingStatus::InProgress => ContextPriority::InProgressFinding,
                FindingStatus::Closed => continue,
            };
            let stable_id = finding.finding_id.to_string();

            candidates.push(Candidate {
                priority,
                stable_id,
                item: CompiledContextItem::Finding(CompiledFindingEntry {
                    finding_id: finding.finding_id,
                    finding_key: finding.finding_key,
                    anchor_id: finding.anchor_id,
                    severity: finding.severity,
                    status: finding.status,
                    description: finding.description,
                    source_refs: finding.source_refs,
                    closing_head_sha: finding.closing_head_sha,
                    close_evidence_refs: finding.close_evidence_refs,
                }),
            });
        }
    }

    // Fixed priority first; stable lexical UUID ordering within each class.
    candidates.sort_by(|left, right| {
        left.priority
            .cmp(&right.priority)
            .then_with(|| left.stable_id.cmp(&right.stable_id))
    });

    let eligible_count = candidates.len();
    let mut selected: Vec<CompiledContextItem> = Vec::new();
    let mut omitted_by_bytes = false;
    let mut omitted_by_entries = false;

    for candidate in candidates {
        if selected.len() >= request.budget.max_entries {
            omitted_by_entries = true;
            continue;
        }

        let mut trial = selected.clone();
        trial.push(candidate.item);

        let omitted_if_selected = eligible_count.saturating_sub(trial.len());
        // conservative: measure the trial with the longest truncation shape so a
        // later, shorter real reason can never push the result over budget.
        let trial_truncated = omitted_if_selected > 0;
        let trial_reason = if trial_truncated {
            TruncationReason::ByteAndEntryLimits
        } else {
            TruncationReason::None
        };
        let trial_result = make_result(
            request,
            trial.clone(),
            omitted_if_selected,
            trial_reason,
            trial_truncated,
        )?;

        if serialized_len_with_report(&trial_result)? <= request.budget.max_output_bytes {
            selected = trial;
        } else {
            omitted_by_bytes = true;
        }
    }

    let omitted = eligible_count.saturating_sub(selected.len());
    let reason = match (omitted_by_bytes, omitted_by_entries) {
        (false, false) => TruncationReason::None,
        (true, false) => TruncationReason::ByteLimit,
        (false, true) => TruncationReason::EntryLimit,
        (true, true) => TruncationReason::ByteAndEntryLimits,
    };

    let mut result = make_result(
        request,
        selected,
        omitted,
        reason,
        omitted > 0,
    )?;

    // The final report is measured against the exact serialized result object.
    // Iterate because output_bytes itself can change the decimal digit count.
    for _ in 0..4 {
        let actual = serde_json::to_vec(&result)?.len();
        if result.budget.output_bytes == actual {
            break;
        }
        result.budget.output_bytes = actual;
    }

    result.validate(&request.budget)?;
    Ok(result)
}

fn make_result(
    request: &CompileContextRequest,
    entries: Vec<CompiledContextItem>,
    entries_omitted: usize,
    truncation_reason: TruncationReason,
    truncated: bool,
) -> AdapterResult<CompileContextResult> {
    let mut result = CompileContextResult {
        work_item_id: request.work_item_id.clone(),
        anchor_id: request.anchor_id,
        role: request.role,
        budget: ContextBudgetReport {
            max_output_bytes: request.budget.max_output_bytes,
            max_entries: request.budget.max_entries,
            output_bytes: 0,
            entries_included: entries.len(),
            entries_omitted,
        },
        truncated,
        truncation_reason,
        entries,
    };

    result.budget.output_bytes = serde_json::to_vec(&result)?.len();
    Ok(result)
}

fn serialized_len_with_report(result: &CompileContextResult) -> AdapterResult<usize> {
    let mut candidate = result.clone();
    candidate.budget.output_bytes = 0;

    // output_bytes is part of the serialized object. Iterate to its stable
    // decimal representation rather than measuring a placeholder.
    for _ in 0..4 {
        let size = serde_json::to_vec(&candidate)?.len();
        if candidate.budget.output_bytes == size {
            return Ok(size);
        }
        candidate.budget.output_bytes = size;
    }
    Ok(serde_json::to_vec(&candidate)?.len())
}
