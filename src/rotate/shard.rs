use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::state_pack::StatePack;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatePackRecord {
    pub key: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatePackShard {
    pub schema_version: String,
    pub state_pack_id: String,
    pub part: usize,
    pub total: usize,
    pub content_hash: String,
    pub records: Vec<StatePackRecord>,
}

fn append_record(records: &mut Vec<StatePackRecord>, key: String, value: Value) {
    records.push(StatePackRecord { key, value });
}

fn flatten_field(records: &mut Vec<StatePackRecord>, key: &str, value: &Value) {
    if let Some(array) = value.as_array() {
        if array.is_empty() {
            append_record(records, format!("{key}#empty"), Value::Null);
        } else {
            for (index, item) in array.iter().enumerate() {
                append_record(records, format!("{key}#{index}"), item.clone());
            }
        }
    } else {
        append_record(records, key.to_owned(), value.clone());
    }
}

pub fn shard_pack(pack: &StatePack, max_bytes: usize) -> Result<Vec<StatePackShard>, String> {
    if max_bytes < 512 {
        return Err("max_bytes must be at least 512".into());
    }

    let object = pack.canonical_record_map()?;
    let id = pack.state_pack_id()?;
    let record_budget = max_bytes.min(8192).saturating_sub(384);
    let mut flattened = Vec::new();

    for (key, value) in object {
        flatten_field(&mut flattened, &key, &value);
    }

    let mut groups: Vec<Vec<StatePackRecord>> = Vec::new();
    let mut current: Vec<StatePackRecord> = Vec::new();

    for record in flattened {
        let mut candidate = current.clone();
        candidate.push(record.clone());

        let bytes = serde_json::to_vec(&candidate).map_err(|e| e.to_string())?;

        if bytes.len() > record_budget {
            if current.is_empty() {
                return Err(format!("single record {} exceeds shard budget", record.key));
            }

            groups.push(current);
            current = vec![record];

            let single_size = serde_json::to_vec(&current)
                .map_err(|e| e.to_string())?
                .len();

            if single_size > record_budget {
                return Err("single record exceeds shard budget".into());
            }
        } else {
            current.push(record);
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }

    if groups.is_empty() {
        return Err("empty state pack".into());
    }

    let total = groups.len();
    let mut result = Vec::with_capacity(total);

    for (index, records) in groups.into_iter().enumerate() {
        let shard = StatePackShard {
            schema_version: "0.1".into(),
            state_pack_id: id.clone(),
            part: index + 1,
            total,
            content_hash: pack.content_hash.clone(),
            records,
        };

        let bytes = serde_json::to_vec(&shard).map_err(|e| e.to_string())?;

        if bytes.len() > max_bytes.min(8192) {
            return Err(format!("shard {} exceeds byte limit", index + 1));
        }

        result.push(shard);
    }

    Ok(result)
}

pub fn reassemble(shards: &[StatePackShard]) -> Result<StatePack, String> {
    let first = shards.first().ok_or_else(|| "no shards".to_owned())?;
    let total = first.total;

    if total == 0 || shards.len() != total {
        return Err("missing shard".into());
    }

    let mut fields: Map<String, Value> = Map::new();
    let mut arrays: std::collections::BTreeMap<String, std::collections::BTreeMap<usize, Value>> =
        std::collections::BTreeMap::new();
    let mut empty_arrays = std::collections::HashSet::new();

    for (index, shard) in shards.iter().enumerate() {
        if shard.schema_version != "0.1"
            || shard.state_pack_id != first.state_pack_id
            || shard.part != index + 1
            || shard.total != total
            || shard.content_hash != first.content_hash
        {
            return Err("shard sequence or metadata mismatch".into());
        }

        for record in &shard.records {
            if let Some((field, suffix)) = record.key.rsplit_once('#') {
                if suffix == "empty" {
                    if !empty_arrays.insert(field.to_owned()) {
                        return Err("duplicate empty array".into());
                    }
                    continue;
                }

                let array_index = suffix
                    .parse::<usize>()
                    .map_err(|_| "invalid array index".to_owned())?;

                if arrays
                    .entry(field.to_owned())
                    .or_default()
                    .insert(array_index, record.value.clone())
                    .is_some()
                {
                    return Err("duplicate array record".into());
                }
            } else if fields
                .insert(record.key.clone(), record.value.clone())
                .is_some()
            {
                return Err("duplicate state pack field".into());
            }
        }
    }

    for field in empty_arrays {
        if arrays.contains_key(&field) || fields.contains_key(&field) {
            return Err("conflicting array records".into());
        }
        fields.insert(field, Value::Array(Vec::new()));
    }

    for (field, values) in arrays {
        let mut result = Vec::with_capacity(values.len());

        for (expected, (index, value)) in values.into_iter().enumerate() {
            if index != expected {
                return Err("array record sequence has a gap".into());
            }
            result.push(value);
        }

        if fields.insert(field, Value::Array(result)).is_some() {
            return Err("array conflicts with ordinary record".into());
        }
    }

    let value = Value::Object(fields);
    let pack: StatePack = serde_json::from_value(value)
        .map_err(|e| format!("invalid reconstructed state pack: {e}"))?;

    if pack.state_pack_id != first.state_pack_id || pack.content_hash != first.content_hash {
        return Err("reconstructed identity mismatch".into());
    }

    if pack.calculate_content_hash()? != first.content_hash {
        return Err("reconstructed content hash mismatch".into());
    }

    pack.validate()?;
    Ok(pack)
}
