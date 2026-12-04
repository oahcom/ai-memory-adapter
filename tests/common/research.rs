use ai_memory_adapter::loop_driver::{
    classify_research, ResearchAccounting, ResearchBrief, ResearchClassification,
    ResearchGateArtifact, ResearchRiskMetadata,
};
use ai_memory_adapter::review_context::{CheckKind, DeterministicCheck};

pub fn skip_research_check(
    work_item_id: &str,
    repository: &str,
    baseline_commit: &str,
    scope_digest: &str,
    head_sha: &str,
) -> DeterministicCheck {
    let risk = ResearchRiskMetadata {
        difficulty: 0,
        uncertainty: 0,
        authority_impact: 0,
        cross_repository_impact: 0,
        security_data_integrity_risk: 0,
        concurrency_state_machine_complexity: 0,
        frozen_contract_affected: false,
        cross_repository_change: false,
        authority_lifecycle_publication_change: false,
        schema_migration_trigger_transaction_or_persistence_change: false,
        security_provenance_trust_or_declassification_change: false,
        concurrency_replay_dedup_or_state_machine_change: false,
        conflicting_specification_semantics: false,
        unclassifiable_difficulty_or_uncertainty: false,
        mechanical_trivial: true,
        single_module: true,
        zero_schema_change: true,
        zero_authority_change: true,
        zero_cross_repository_change: true,
        no_concurrency_or_semantic_contract_implication: true,
        all_symbols_callers_and_contracts_verified: true,
        no_unresolved_assumptions: true,
    };
    let decision = classify_research(Some(&risk));
    assert_eq!(
        decision.classification,
        ResearchClassification::SkipResearch
    );
    let brief = ResearchBrief {
        research_id: format!("research-{work_item_id}"),
        work_item_id: work_item_id.into(),
        repository: repository.into(),
        baseline_commit: baseline_commit.into(),
        scope_digest: scope_digest.into(),
        classification: decision.classification,
        score: decision.score,
        dossier_ref: String::new(),
        authority_findings: vec![],
        unresolved_authority_findings: vec![],
        compatibility_findings: vec![],
        semantic_conflicts: vec![],
        ranked_options: vec![],
        selected_recommendation: "No research needed for verified mechanical change".into(),
        open_questions: vec![],
        conclusion: "Mechanical single-module task".into(),
        residual_unknowns: vec![],
        skip_justification: "All skip conditions are verified: mechanical, single-module, no schema/authority/cross-repository/concurrency implications, complete symbol/caller/contract verification, and no unresolved assumptions".into(),
        status: ai_memory_adapter::loop_driver::ResearchBriefStatus::Ready,
        accounting: ResearchAccounting {
            tokens_used: 0,
            turns_used: 0,
            estimated_effort_percent: 1,
            budget_exhausted: false,
        },
    };
    let gate = ResearchGateArtifact {
        risk_metadata: Some(risk),
        decision,
        dossier: None,
        brief: Some(brief),
    };
    let result = serde_json::to_string(&gate).expect("research fixture serializes");
    DeterministicCheck {
        check_id: format!("research-gate/{}", work_item_id),
        kind: CheckKind::ResearchArtifact,
        command: "research-gate/v1".into(),
        result,
        source_ref: format!("research:{}:research-{}", work_item_id, work_item_id),
        head_sha: head_sha.into(),
        trusted_executor: false,
        completed: true,
    }
}

#[allow(dead_code)]
pub fn skip_research_gate(
    work_item_id: &str,
    repository: &str,
    baseline_commit: &str,
    scope_digest: &str,
) -> ResearchGateArtifact {
    let check = skip_research_check(
        work_item_id,
        repository,
        baseline_commit,
        scope_digest,
        "head",
    );
    serde_json::from_str(&check.result).expect("skip research artifact parses")
}
