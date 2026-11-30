use super::state_pack::StatePack;

pub const MAX_HANDOFF_BYTES: usize = 2048;

pub fn render_handoff(pack: &StatePack) -> Result<String, String> {
    pack.validate()?;

    let completed = pack
        .completed_actions
        .iter()
        .filter_map(|action| {
            action
                .get("idempotency_key")
                .and_then(serde_json::Value::as_str)
        })
        .collect::<Vec<_>>()
        .join(",");

    let pending = pack
        .pending_actions
        .iter()
        .filter_map(|action| {
            action
                .get("idempotency_key")
                .and_then(serde_json::Value::as_str)
        })
        .collect::<Vec<_>>()
        .join(",");

    let prompt = format!(
        "SESSION ROTATION HANDOFF v0.1\n\
         FRESH SESSION: previous chat history is not a source of truth.\n\
         WorkItem: {work_item}\n\
         Repository: {repo}\n\
         PR: {pr}\n\
         Base SHA: {base}\n\
         Head SHA: {head}\n\
         StatePack: {id}\n\
         ContentHash: {hash}\n\
         FrozenSpec: {spec}/{version}/{spec_hash}\n\
         OpenFindingsHash: {findings}\n\
         AttemptRound: {round}\n\
         CompletedActionKeys: {completed}\n\
         PendingActionKeys: {pending}\n\
         Retrieve all MA shards and verify ContentHash before work.\n\
         Verify GitHub head and SO FSM state_version.\n\
         Never repeat CompletedActionKeys.\n\
         Resume only an eligible pending action.\n\
         Preserve budgets, capability_scope and publication_fence.\n\
         Never read previous chat history or invent ExactAnchor.\n",
        work_item = pack.work_item_id,
        repo = pack.repo,
        pr = pack.pr,
        base = pack.base_sha,
        head = pack.head_sha,
        id = pack.state_pack_id,
        hash = pack.content_hash,
        spec = pack.frozen_spec.as_ref().map_or("", |v| v.spec_id.as_str()),
        version = pack.frozen_spec.as_ref().map_or(0, |v| v.version),
        spec_hash = pack
            .frozen_spec
            .as_ref()
            .map_or("", |v| v.content_hash.as_str()),
        findings = pack.open_findings_hash,
        round = pack.attempt_round,
        completed = completed,
        pending = pending,
    );

    if prompt.len() > MAX_HANDOFF_BYTES {
        return Err(format!(
            "handoff prompt exceeds {} bytes: {}",
            MAX_HANDOFF_BYTES,
            prompt.len()
        ));
    }
    Ok(prompt)
}
