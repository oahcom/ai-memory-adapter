use super::*;

#[async_trait::async_trait]
impl MemoryAdapter for SqliteStorage {
    async fn store(&self, entry: MemoryEntry) -> AdapterResult<Uuid> {
        entry.validate()?;

        let embedding_json = entry
            .embedding
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let metadata_json = serde_json::to_string(&entry.metadata)?;
        // B2-STAGE-2: the hash covers exactly the UTF-8 bytes bound below, so a
        // recomputation from the stored content always matches.
        let content_hash = crate::storage::content_hash::content_hash(&entry.content);

        // Content equality is not record identity: a second record with the same
        // (work_item_id, content_hash) is inserted under its own id. Duplicates
        // are legal; the audit reports them and never rejects a write.
        sqlx::query(
            "INSERT INTO memories (id, session_id, work_item_id, content, content_hash, embedding_json, metadata_json, created_at, access_count, last_accessed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(entry.id.to_string())
        .bind(&entry.session_id)
        .bind(&entry.work_item_id)
        .bind(&entry.content)
        .bind(&content_hash)
        .bind(embedding_json)
        .bind(metadata_json)
        .bind(entry.created_at.to_rfc3339_opts(SecondsFormat::Nanos, true))
        .bind(entry.access_count)
        .bind(entry.last_accessed.to_rfc3339_opts(SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .map_err(storage_error)?;

        Ok(entry.id)
    }

    async fn query(&self, query: &Query) -> AdapterResult<Vec<MemoryEntry>> {
        self.query_flat_impl(query, None, false).await
    }

    async fn query_authorized(
        &self,
        query: &Query,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        let work_item_id = query
            .work_item_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()))?;
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        let session_id = query
            .session_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SESSION_DENIED".to_owned()))?;
        if !principal.permits_session(session_id) {
            return Err(AdapterError::Storage(
                "CAPABILITY_SESSION_DENIED".to_owned(),
            ));
        }
        // Legacy MemoryEntry has no independently persisted provenance graph.
        // Therefore even an authenticated caller receives only explicitly public
        // records through this API; additionally constrain every row to a session
        // explicitly carried by the verified capability.
        let mut entries = self.query(query).await?;
        entries.retain(|entry| principal.permits_session(&entry.session_id));
        Ok(entries)
    }

    async fn inject_context_authorized(
        &self,
        session_id: &str,
        work_item_id: &str,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        if !principal.permits_session(session_id) {
            return Err(AdapterError::Storage(
                "CAPABILITY_SESSION_DENIED".to_owned(),
            ));
        }
        let query = Query {
            text: String::new(),
            session_id: Some(session_id.to_owned()),
            work_item_id: Some(work_item_id.to_owned()),
            limit: 10,
            threshold: 0.0,
        };
        let entries = self.query_authorized(&query, principal).await?;
        Ok(entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry.created_at.to_rfc3339(),
                    escape_context_content(&entry.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn inject_work_item_authorized(
        &self,
        work_item_id: &str,
        query_text: &str,
        principal: &StructuredPrincipal,
    ) -> AdapterResult<String> {
        if work_item_id.trim().is_empty() || query_text.trim().is_empty() {
            return Err(AdapterError::Validation(
                "work_item_id and query_text must not be empty".into(),
            ));
        }
        principal.validate_scope(work_item_id, "memory.retrieve")?;
        let query = Query {
            text: query_text.to_owned(),
            session_id: None,
            work_item_id: Some(work_item_id.to_owned()),
            limit: 10,
            threshold: 0.0,
        };
        let entries = self.query_authorized(&query, principal).await?;
        Ok(entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry.created_at.to_rfc3339(),
                    escape_context_content(&entry.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn inject_context(&self, session_id: &str) -> AdapterResult<String> {
        if session_id.trim().is_empty() {
            return Err(AdapterError::Validation(
                "session_id must not be empty".into(),
            ));
        }

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        let rows = sqlx::query("SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories WHERE session_id = ? AND length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536) ORDER BY last_accessed DESC, created_at DESC LIMIT 10")
            .bind(session_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        let now = Utc::now();
        let mut entries = Vec::with_capacity(rows.len());

        for row in rows {
            let mut entry = decode_entry(&row)?;
            if !legacy_context_metadata_is_safe(&entry.metadata) {
                continue;
            }
            record_access(&mut entry, now)?;
            sqlx::query("UPDATE memories SET access_count = ?, last_accessed = ? WHERE id = ?")
                .bind(entry.access_count)
                .bind(
                    entry
                        .last_accessed
                        .to_rfc3339_opts(SecondsFormat::Nanos, true),
                )
                .bind(entry.id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            entries.push(entry);
        }

        tx.commit().await.map_err(storage_error)?;

        let context = entries
            .iter()
            .map(|e| {
                format!(
                    "[{}] {}",
                    e.created_at.to_rfc3339(),
                    escape_context_content(&e.content)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        Ok(context)
    }
}

/// Increment access metadata without violating MemoryEntry invariants.
fn record_access(entry: &mut MemoryEntry, accessed_at: DateTime<Utc>) -> AdapterResult<()> {
    entry.access_count = entry
        .access_count
        .checked_add(1)
        .ok_or_else(|| AdapterError::Storage("access_count overflow".into()))?;

    entry.last_accessed = if accessed_at < entry.created_at {
        entry.created_at
    } else {
        accessed_at
    };

    Ok(())
}

fn parse_timestamp(value: String) -> AdapterResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value)
        .map(|t| t.with_timezone(&Utc))
        .map_err(storage_error)
}

fn decode_entry(row: &sqlx::sqlite::SqliteRow) -> AdapterResult<MemoryEntry> {
    let id_text: String = row.try_get("id").map_err(storage_error)?;
    let id = Uuid::parse_str(&id_text).map_err(storage_error)?;

    let embedding_text: Option<String> = row.try_get("embedding_json").map_err(storage_error)?;
    let embedding = embedding_text
        .map(|v| serde_json::from_str::<Vec<f32>>(&v))
        .transpose()?;

    let metadata_text: String = row.try_get("metadata_json").map_err(storage_error)?;
    let metadata = serde_json::from_str(&metadata_text)?;

    let created_at = parse_timestamp(row.try_get("created_at").map_err(storage_error)?)?;
    let last_accessed = parse_timestamp(row.try_get("last_accessed").map_err(storage_error)?)?;

    Ok(MemoryEntry {
        id,
        session_id: row.try_get("session_id").map_err(storage_error)?,
        work_item_id: row.try_get("work_item_id").map_err(storage_error)?,
        content: row.try_get("content").map_err(storage_error)?,
        embedding,
        metadata,
        created_at,
        access_count: row.try_get("access_count").map_err(storage_error)?,
        last_accessed,
    })
}

/// Returns whether a character belongs to one of the supported CJK
/// Unified Ideographs or Compatibility Ideographs Unicode blocks.
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

/// Tokenizes text while preserving the original alphanumeric segments.
///
/// Every segment is emitted as a complete lowercase token, preserving
/// the previous behavior for English-only text.
///
/// Additionally, each contiguous CJK run emits:
/// - Character unigrams, allowing single-character partial matches.
/// - Character bigrams, allowing multi-character partial matches.
///
/// Punctuation separates segments and CJK runs. No external dependencies
/// are required.
pub fn tokenize(text: &str) -> HashSet<String> {
    let mut tokens = HashSet::new();

    for segment in text.split(|c: char| !c.is_alphanumeric()) {
        if segment.is_empty() {
            continue;
        }

        // Preserve the complete segment token.
        tokens.insert(segment.to_lowercase());

        let chars: Vec<char> = segment.chars().collect();
        let mut index = 0;

        while index < chars.len() {
            if !is_cjk(chars[index]) {
                index += 1;
                continue;
            }

            // Find the end of this contiguous CJK run.
            let start = index;
            while index < chars.len() && is_cjk(chars[index]) {
                index += 1;
            }

            let run = &chars[start..index];

            // Emit character unigrams.
            for ch in run {
                tokens.insert(ch.to_string());
            }

            // Emit character bigrams.
            for pair in run.windows(2) {
                tokens.insert(pair.iter().collect());
            }
        }
    }

    tokens
}

/// Classification used only by [`lexical_score`] when deciding whether a token
/// carries enough matching span to count as evidence.
///
/// Deliberately separate from [`is_cjk`], which drives `tokenize()` n-gram
/// expansion. That function is a tokenizer contract and is intentionally left
/// unchanged here: widening it would alter how supplementary-plane runs are
/// expanded into unigrams and bigrams. Keeping the two classifications apart is
/// a recorded trade-off, not an oversight.
fn is_cjk_unigram_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EE5F
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x3134F
            | 0x31350..=0x323AF
    )
}

/// Scores the fraction of effective query tokens found in the content.
///
/// Single-character CJK tokens are excluded because they are unigrams,
/// not sufficient evidence of lexical relevance. Multi-character tokens
/// and non-CJK tokens, including single-character English words, remain
/// eligible to contribute to the score.
pub fn lexical_score(query_tokens: &HashSet<String>, content: &str) -> f32 {
    if query_tokens.is_empty() {
        return 0.0;
    }

    // Single-character CJK tokens are unigrams, not sufficient evidence
    // of lexical relevance. Keep multi-character tokens and all non-CJK
    // tokens, including single-character English words.
    let effective_tokens: Vec<&String> = query_tokens
        .iter()
        .filter(|token| {
            let mut chars = token.chars();
            !matches!(
                (chars.next(), chars.next()),
                (Some(ch), None) if is_cjk_unigram_char(ch)
            )
        })
        .collect();

    // A query containing only single-character CJK unigrams has no
    // effective matching span.
    if effective_tokens.is_empty() {
        return 0.0;
    }

    let content_tokens = tokenize(content);
    let matched = effective_tokens
        .iter()
        .copied()
        .filter(|t| content_tokens.contains(*t))
        .count();
    matched as f32 / effective_tokens.len() as f32
}

/// Returns whether a SQLite result code means the primary `SQLITE_BUSY` error,
/// including its extended variants.
///
/// Only the primary code in the low byte is inspected, so
/// `SQLITE_BUSY_RECOVERY` (261) and `SQLITE_BUSY_SNAPSHOT` (517) match while
/// `SQLITE_LOCKED` and its variants do not. Negative values are not result
/// codes: masking them would turn `-251` into `5` and retry a non-BUSY error.
pub(super) fn is_sqlite_busy_code(code: Option<&str>) -> bool {
    code.and_then(|code| code.parse::<i32>().ok())
        .is_some_and(|code| code >= 0 && code & 0xff == 5)
}

impl SqliteStorage {
    /// Flat v0.2 retrieval authorized by a verified capability.
    pub async fn query_flat_authorized(
        &self,
        query: &Query,
        capability: &VerifiedCapability,
        cross_session: bool,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        let work_item_id = query
            .work_item_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()))?;

        if !capability.permits_work_item(work_item_id) {
            return Err(AdapterError::Storage("CAPABILITY_SCOPE_DENIED".to_owned()));
        }

        if !capability.permits_operation(crate::capability::OP_MEMORY_RETRIEVE) {
            return Err(AdapterError::Storage(
                "CAPABILITY_OPERATION_DENIED".to_owned(),
            ));
        }

        if cross_session
            && !capability.permits_operation(crate::capability::OP_MEMORY_RETRIEVE_CROSS_SESSION)
        {
            return Err(AdapterError::Storage(
                "CAPABILITY_OPERATION_DENIED".to_owned(),
            ));
        }

        if !cross_session {
            let session_id = query
                .session_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AdapterError::Storage("CAPABILITY_SESSION_DENIED".to_owned()))?;

            if !capability.permits_session(session_id) {
                return Err(AdapterError::Storage(
                    "CAPABILITY_SESSION_DENIED".to_owned(),
                ));
            }
        } else if query.session_id.is_some() {
            return Err(AdapterError::Storage(
                "INVALID_CROSS_SESSION_QUERY".to_owned(),
            ));
        }

        self.query_flat_impl(query, Some(capability), cross_session)
            .await
    }

    async fn query_flat_impl(
        &self,
        query: &Query,
        capability: Option<&VerifiedCapability>,
        cross_session: bool,
    ) -> AdapterResult<Vec<MemoryEntry>> {
        query.validate()?;

        // P0-1: Bound the candidate set at the SQL level.
        // candidate_limit = clamp(result_limit * 10, 100, MAX_QUERY_CANDIDATES).
        let candidate_limit = query
            .limit
            .saturating_mul(10)
            .clamp(100, MAX_QUERY_CANDIDATES);

        // Allocate 20% to older candidates; integer remainder goes to recent.
        let older_slots = ((candidate_limit * 20) / 100).max(1);
        let recent_slots = candidate_limit - older_slots;

        let mut tx = self.pool.begin().await.map_err(storage_error)?;

        // Candidate selection keeps the 80/20 recent/older split and applies the
        // same work-item/session scope predicate to both layers.
        let filter_clause = match (&query.work_item_id, &query.session_id) {
            (Some(_), Some(_)) => " WHERE work_item_id = ? AND session_id = ?",
            (Some(_), None) => " WHERE work_item_id = ?",
            (None, Some(_)) => " WHERE session_id = ?",
            (None, None) => "",
        };

        let bounded_filter_clause = if filter_clause.is_empty() {
            " WHERE length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536)".to_owned()
        } else {
            format!("{filter_clause} AND length(CAST(content AS BLOB)) <= 8192 AND length(CAST(metadata_json AS BLOB)) <= 65536 AND (embedding_json IS NULL OR length(CAST(embedding_json AS BLOB)) <= 65536)")
        };
        let recent_sql = format!(
            "SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories{} ORDER BY last_accessed DESC, id DESC LIMIT ?",
            bounded_filter_clause
        );
        let older_sql = format!(
            "SELECT id, session_id, work_item_id, content, embedding_json, metadata_json, created_at, access_count, last_accessed FROM memories{} ORDER BY last_accessed ASC, id ASC LIMIT ?",
            bounded_filter_clause
        );

        let mut recent_query = sqlx::query(&recent_sql);
        if let Some(work_item_id) = &query.work_item_id {
            recent_query = recent_query.bind(work_item_id);
        }
        if let Some(session_id) = &query.session_id {
            recent_query = recent_query.bind(session_id);
        }
        let recent_rows = recent_query
            .bind(recent_slots as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        let mut older_query = sqlx::query(&older_sql);
        if let Some(work_item_id) = &query.work_item_id {
            older_query = older_query.bind(work_item_id);
        }
        if let Some(session_id) = &query.session_id {
            older_query = older_query.bind(session_id);
        }
        let older_rows = older_query
            .bind(older_slots as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(storage_error)?;

        // Deduplicate by TEXT id. Recent-layer rows take priority.
        let mut seen_ids = std::collections::HashSet::<String>::new();
        let mut rows = Vec::with_capacity(candidate_limit);

        for row in recent_rows.into_iter().chain(older_rows) {
            let id: String = row.try_get("id").map_err(storage_error)?;

            if seen_ids.insert(id) {
                rows.push(row);
            }
        }

        #[cfg(any(test, feature = "test-support"))]
        {
            let ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|row| row.try_get::<String, _>("id").ok())
                .filter_map(|text| Uuid::parse_str(&text).ok())
                .collect();
            self.record_query_candidates(rows.len(), ids);
        }

        let query_tokens = tokenize(&query.text);
        let mut matches: Vec<(f32, MemoryEntry)> = Vec::new();

        for row in rows {
            let entry = decode_entry(&row)?;
            let is_public = legacy_context_metadata_is_safe(&entry.metadata);

            let is_private_authorized = capability.is_some_and(|verified| {
                verified.permits_work_item(entry.work_item_id.as_deref().unwrap_or_default())
                    && verified.permits_operation(crate::capability::OP_MEMORY_RETRIEVE)
                    && if cross_session {
                        verified
                            .permits_operation(crate::capability::OP_MEMORY_RETRIEVE_CROSS_SESSION)
                    } else {
                        verified.permits_session(&entry.session_id)
                    }
            });

            if !is_public && !is_private_authorized {
                continue;
            }
            let score = lexical_score(&query_tokens, &entry.content);
            if score >= query.threshold {
                matches.push((score, entry));
            }
        }

        matches.sort_by(|(sa, ea), (sb, eb)| {
            sb.total_cmp(sa)
                .then_with(|| eb.created_at.cmp(&ea.created_at))
        });
        matches.truncate(query.limit);

        let now = Utc::now();
        let mut results = Vec::with_capacity(matches.len());

        for (_, mut entry) in matches {
            record_access(&mut entry, now)?;
            sqlx::query("UPDATE memories SET access_count = ?, last_accessed = ? WHERE id = ?")
                .bind(entry.access_count)
                .bind(
                    entry
                        .last_accessed
                        .to_rfc3339_opts(SecondsFormat::Nanos, true),
                )
                .bind(entry.id.to_string())
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            results.push(entry);
        }

        tx.commit().await.map_err(storage_error)?;
        Ok(results)
    }
}
