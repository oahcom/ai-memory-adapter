#[path = "common/research.rs"]
mod research;

use ai_memory_adapter::loop_driver::{
    classify_research, validate_research_gate, EvidenceDossier, RankedResearchOption,
    ResearchAcceptanceCriterion, ResearchAccounting, ResearchApplicability, ResearchBrief,
    ResearchClassification, ResearchDecision, ResearchEvidence, ResearchEvidenceTrust,
    ResearchGateArtifact, ResearchRiskMetadata, ResearchSymbolEvidence,
};

fn risk() -> ResearchRiskMetadata {
    ResearchRiskMetadata {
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
        mechanical_trivial: false,
        single_module: false,
        zero_schema_change: false,
        zero_authority_change: false,
        zero_cross_repository_change: false,
        no_concurrency_or_semantic_contract_implication: false,
        all_symbols_callers_and_contracts_verified: false,
        no_unresolved_assumptions: false,
    }
}

fn verified(id: &str) -> ResearchEvidence {
    ResearchEvidence {
        evidence_id: id.to_owned(),
        description: format!("directly inspected {id}"),
        source_ref: format!("git:{id}"),
        trust: ResearchEvidenceTrust::Verified,
        mandatory: true,
    }
}

fn deep_gate(
    work_item: &str,
    repository: &str,
    baseline: &str,
    scope: &str,
) -> ResearchGateArtifact {
    let mut risk = risk();
    risk.cross_repository_change = true;
    let decision = classify_research(Some(&risk));
    let dossier = EvidenceDossier {
        dossier_id: "dossier-1".into(),
        repository: repository.into(),
        baseline_commit: baseline.into(),
        scope_digest: scope.into(),
        symbols: vec![ResearchSymbolEvidence {
            symbol: "dispatch_pending".into(),
            path: "src/loop_dispatch.rs".into(),
            start_line: 500,
            end_line: 550,
            definition_ref: "src/loop_dispatch.rs:500-550".into(),
            caller_refs: vec!["src/bin/loop-dispatcher.rs:170".into()],
            caller_search_reason: None,
            trust: ResearchEvidenceTrust::Verified,
        }],
        database_invariants: ResearchApplicability::NotApplicable {
            reason: "No database schema or persistence behavior is changed".into(),
        },
        cross_repository_compatibility: ResearchApplicability::Applicable {
            evidence: vec![verified("SO-R1-contract")],
        },
        frozen_contract_compatibility: ResearchApplicability::NotApplicable {
            reason: "No Frozen Contract v2.3 boundary is affected by this fixture".into(),
        },
        failure_mode_analysis: "Missing and stale artifacts fail closed".into(),
        semantic_conflict_analysis: "No unresolved semantic conflict".into(),
        ranked_alternatives: vec![RankedResearchOption {
            rank: 1,
            option: "Validate before dispatch".into(),
            trade_offs: "Fail-closed; requires explicit evidence".into(),
        }],
        acceptance_criteria: vec![ResearchAcceptanceCriterion {
            criterion_id: "AC-001".into(),
            statement: "No DecisionRequest without READY research".into(),
            evidence_refs: vec!["source-inspection".into()],
        }],
        evidence: vec![verified("source-inspection")],
    };
    let brief = ResearchBrief {
        research_id: "research-1".into(),
        work_item_id: work_item.into(),
        repository: repository.into(),
        baseline_commit: baseline.into(),
        scope_digest: scope.into(),
        classification: decision.classification,
        score: decision.score,
        dossier_ref: dossier.dossier_id.clone(),
        authority_findings: vec!["SO-MCP remains sole lifecycle authority".into()],
        unresolved_authority_findings: vec![],
        compatibility_findings: vec!["Four-operation stdio surface unchanged".into()],
        semantic_conflicts: vec![],
        ranked_options: dossier.ranked_alternatives.clone(),
        selected_recommendation: "Validate before dispatch".into(),
        open_questions: vec![],
        conclusion: "Research is complete for the frozen scope".into(),
        residual_unknowns: vec![],
        skip_justification: String::new(),
        status: ai_memory_adapter::loop_driver::ResearchBriefStatus::Ready,
        accounting: ResearchAccounting {
            tokens_used: 12000,
            turns_used: 8,
            estimated_effort_percent: 55,
            budget_exhausted: false,
        },
    };
    ResearchGateArtifact {
        risk_metadata: Some(risk),
        decision,
        dossier: Some(dossier),
        brief: Some(brief),
    }
}

#[test]
fn verified_mechanical_task_can_skip_research() {
    let mut value = risk();
    value.mechanical_trivial = true;
    value.single_module = true;
    value.zero_schema_change = true;
    value.zero_authority_change = true;
    value.zero_cross_repository_change = true;
    value.no_concurrency_or_semantic_contract_implication = true;
    value.all_symbols_callers_and_contracts_verified = true;
    value.no_unresolved_assumptions = true;
    assert_eq!(
        classify_research(Some(&value)).classification,
        ResearchClassification::SkipResearch
    );
}

#[test]
fn skip_without_justification_is_blocked() {
    let check =
        research::skip_research_check("WI-1", "owner/repo", &"a".repeat(40), "scope-1", "head");
    let mut gate: ResearchGateArtifact = serde_json::from_str(&check.result).unwrap();
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_ok());
    gate.brief.as_mut().unwrap().skip_justification.clear();
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn localized_uncertainty_requires_light_research() {
    let mut value = risk();
    value.uncertainty = 3;
    assert_eq!(
        classify_research(Some(&value)).classification,
        ResearchClassification::LightResearch
    );
}

#[test]
fn cross_repository_and_frozen_contract_overrides_require_deep_research() {
    let mut value = risk();
    value.cross_repository_change = true;
    assert_eq!(
        classify_research(Some(&value)).classification,
        ResearchClassification::DeepResearch
    );
    value.cross_repository_change = false;
    value.frozen_contract_affected = true;
    assert_eq!(
        classify_research(Some(&value)).classification,
        ResearchClassification::DeepResearch
    );
}

#[test]
fn missing_risk_metadata_defaults_to_deep_research() {
    assert_eq!(
        classify_research(None).classification,
        ResearchClassification::DeepResearch
    );
    let mut ambiguous = risk();
    ambiguous.unclassifiable_difficulty_or_uncertainty = true;
    assert_eq!(
        classify_research(Some(&ambiguous)).classification,
        ResearchClassification::DeepResearch
    );
}

#[test]
fn explicit_override_cannot_be_downgraded_to_skip() {
    let mut value = risk();
    value.cross_repository_change = true;
    let mut gate = deep_gate("WI-1", "owner/repo", "a".repeat(40).as_str(), "scope-1");
    gate.risk_metadata = Some(value);
    gate.decision = ResearchDecision {
        classification: ResearchClassification::SkipResearch,
        score: 0,
        override_reasons: vec![],
    };
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());

    let mut inconsistent_zero_flags = risk();
    inconsistent_zero_flags.authority_impact = 1;
    assert_eq!(
        classify_research(Some(&inconsistent_zero_flags)).classification,
        ResearchClassification::LightResearch,
        "non-zero authority impact must invalidate a SKIP proof even if its boolean flag claims zero"
    );

    let mut inconsistent_concurrency = risk();
    inconsistent_concurrency.concurrency_state_machine_complexity = 1;
    assert_eq!(
        classify_research(Some(&inconsistent_concurrency)).classification,
        ResearchClassification::LightResearch,
        "non-zero concurrency complexity must invalidate a SKIP proof"
    );
}

#[test]
fn light_research_requires_bounded_verified_symbol_evidence() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    let mut risk = risk();
    risk.difficulty = 2;
    risk.uncertainty = 2;
    let decision = classify_research(Some(&risk));
    gate.risk_metadata = Some(risk);
    gate.decision = decision.clone();
    let brief = gate.brief.as_mut().unwrap();
    brief.classification = decision.classification;
    brief.score = decision.score;
    brief.accounting.estimated_effort_percent = 15;
    brief.residual_unknowns = vec!["One non-blocking caller remains to be checked".into()];
    let readiness = validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1",
    );
    assert!(readiness.is_ok(), "unexpected N/A rejection: {readiness:?}");
    gate.dossier.as_mut().unwrap().symbols.clear();
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn deep_research_rejects_unresolved_semantic_conflicts() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    gate.brief.as_mut().unwrap().semantic_conflicts =
        vec!["Spec A contradicts implementation B".into()];
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn missing_dossier_blocks_deep_research() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    gate.dossier = None;
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn missing_mandatory_symbol_map_blocks_deep_research() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    gate.dossier.as_mut().unwrap().symbols.clear();
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn unverified_or_conflicted_mandatory_invariants_block_deep_research() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    gate.dossier
        .as_mut()
        .unwrap()
        .cross_repository_compatibility = ResearchApplicability::Applicable {
        evidence: vec![ResearchEvidence {
            trust: ResearchEvidenceTrust::Unverified,
            ..verified("unverified")
        }],
    };
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
    gate.dossier
        .as_mut()
        .unwrap()
        .cross_repository_compatibility = ResearchApplicability::Applicable {
        evidence: vec![ResearchEvidence {
            trust: ResearchEvidenceTrust::Conflicted,
            ..verified("conflicted")
        }],
    };
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn stale_baseline_and_wrong_work_item_are_rejected() {
    let gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"b".repeat(40),
        "scope-1"
    )
    .is_err());
    assert!(validate_research_gate(
        Some(&gate),
        "WI-2",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn deep_research_requires_compatibility_matrix_and_acceptance_criteria() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    gate.dossier.as_mut().unwrap().frozen_contract_compatibility =
        ResearchApplicability::Applicable { evidence: vec![] };
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
    gate.dossier.as_mut().unwrap().frozen_contract_compatibility =
        ResearchApplicability::NotApplicable {
            reason: "not affected".into(),
        };
    gate.dossier.as_mut().unwrap().acceptance_criteria.clear();
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}

#[test]
fn explicit_not_applicable_sections_are_accepted() {
    let gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    let readiness = validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1",
    );
    assert!(readiness.is_ok(), "unexpected N/A rejection: {readiness:?}");
}

#[test]
fn scope_expansion_invalidates_the_research_brief() {
    let gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-2"
    )
    .is_err());
}

#[test]
fn budget_exhaustion_never_allows_ready_research() {
    let mut gate = deep_gate("WI-1", "owner/repo", &"a".repeat(40), "scope-1");
    let brief = gate.brief.as_mut().unwrap();
    assert_eq!(
        brief.status,
        ai_memory_adapter::loop_driver::ResearchBriefStatus::Ready
    );
    brief.accounting.budget_exhausted = true;
    assert!(validate_research_gate(
        Some(&gate),
        "WI-1",
        "owner/repo",
        &"a".repeat(40),
        "scope-1"
    )
    .is_err());
}
