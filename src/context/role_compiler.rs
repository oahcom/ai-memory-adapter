//! Deterministic, role-scoped compilation of typed engineering records.

use crate::adapter::{
    AdapterError, AdapterResult, ExactAnchor, InvariantSeverity, RecordContent, RecordState, Role,
    TypedRecord,
};
use crate::context::injector::{escape_context_content, escape_context_field};
use crate::context::CharBudget;
use crate::storage::engineering::EngineeringStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleContext {
    pub work_item_id: String,
    pub role: Role,
    pub text: String,
    pub records_included: usize,
    pub entries_omitted: usize,
    pub chars_used: usize,
}

pub struct RoleCompiler<'a> {
    store: &'a EngineeringStore,
}

impl<'a> RoleCompiler<'a> {
    pub fn new(store: &'a EngineeringStore) -> Self {
        Self { store }
    }

    /// `role` is supplied by trusted in-process code. Protocol handlers must
    /// resolve it from their trusted launch context, never from request JSON.
    pub async fn compile_view(
        &self,
        work_item_id: &str,
        role: Role,
        current_anchor: Option<&ExactAnchor>,
        limit: u32,
        max_chars: usize,
        include_superseded: bool,
    ) -> AdapterResult<RoleContext> {
        if work_item_id.trim().is_empty() || work_item_id.len() > 128 {
            return Err(AdapterError::Validation("invalid work_item_id".into()));
        }
        if limit == 0 || limit > 500 || max_chars == 0 || max_chars > 100_000 {
            return Err(AdapterError::Validation(
                "invalid role view resource limit".into(),
            ));
        }

        let records = self.store.list_typed(work_item_id, role, limit).await?;
        let mut eligible: Vec<TypedRecord> = records
            .into_iter()
            .filter(|record| include_superseded || record.state == RecordState::Active)
            .collect();
        eligible.sort_by(|left, right| {
            priority(left)
                .cmp(&priority(right))
                .then_with(|| left.created_at.cmp(&right.created_at))
                .then_with(|| left.record_id.cmp(&right.record_id))
        });

        let mut mandatory = Vec::new();
        let mut optional = Vec::new();
        for record in eligible {
            if record.is_non_discardable() {
                mandatory.push(record);
            } else {
                optional.push(record);
            }
        }

        let mut budget = CharBudget::new(max_chars);
        let mut text = String::new();
        let mut records_included = 0usize;
        for record in mandatory {
            let line = render_record(&record, current_anchor)?;
            let needed = line.chars().count() + usize::from(!text.is_empty());
            if !budget.admit(needed) {
                return Err(AdapterError::Validation("BUDGET_INSUFFICIENT".into()));
            }
            append_line(&mut text, &line);
            records_included += 1;
        }

        let mut entries_omitted = 0usize;
        for record in optional {
            let line = render_record(&record, current_anchor)?;
            let needed = line.chars().count() + usize::from(!text.is_empty());
            if !budget.admit(needed) {
                entries_omitted += 1;
                continue;
            }
            append_line(&mut text, &line);
            records_included += 1;
        }

        Ok(RoleContext {
            work_item_id: work_item_id.to_owned(),
            role,
            text,
            records_included,
            entries_omitted,
            chars_used: budget.used(),
        })
    }
}

fn priority(record: &TypedRecord) -> u8 {
    match &record.content {
        RecordContent::Invariant(invariant) => match (invariant.status, invariant.severity) {
            (crate::adapter::InvariantStatus::Active, InvariantSeverity::Critical) => 0,
            (crate::adapter::InvariantStatus::Active, InvariantSeverity::Blocking) => 1,
            _ => 6,
        },
        RecordContent::OpenFinding(finding)
            if finding.status == crate::adapter::FindingStatus::Open =>
        {
            2
        }
        RecordContent::Ruling(_) => 3,
        RecordContent::Attempt(_) => 4,
        RecordContent::AntiPattern(_) => 5,
        RecordContent::OpenFinding(_) => 6,
    }
}

fn render_record(
    record: &TypedRecord,
    current_anchor: Option<&ExactAnchor>,
) -> AdapterResult<String> {
    let historical = current_anchor.is_some_and(|anchor| !record.exact_anchor.matches(anchor));
    let content = serde_json::to_string(&record.content)?;
    let encoded = escape_context_content(&content);
    Ok(format!(
        "[record_id={} type={} priority={} state={} anchor={} created_at={}] {}",
        escape_context_field(&record.record_id),
        record.record_type.as_str(),
        priority(record),
        state_name(record.state),
        if historical {
            "historical"
        } else {
            "matching_or_unspecified"
        },
        record.created_at.to_rfc3339(),
        encoded,
    ))
}

fn state_name(state: RecordState) -> &'static str {
    match state {
        RecordState::Active => "active",
        RecordState::Superseded => "superseded",
        RecordState::Closed => "closed",
        RecordState::Invalidated => "invalidated",
    }
}

fn append_line(output: &mut String, line: &str) {
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(line);
}
