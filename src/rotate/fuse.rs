use serde::{Deserialize, Serialize};

use super::state_pack::{sha256, utc_now, valid_sha256};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FuseState {
    Armed,
    Triggered,
    Released,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FuseReason {
    MaxFixRounds,
    ErrorFingerprintRepeat,
    SessionRotate,
    OwnerOverride,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FuseEvent {
    pub event_id: String,
    pub work_item_id: String,
    pub state: FuseState,
    pub reason: FuseReason,
    pub source_session_id: Option<String>,
    pub actor_role: String,
    pub created_at: String,
    pub previous_event_id: Option<String>,
}

impl FuseEvent {
    pub fn session_rotation(
        work_item_id: &str,
        source_session_id: &str,
        previous_event_id: Option<String>,
    ) -> Result<Self, String> {
        if work_item_id.trim().is_empty() || source_session_id.trim().is_empty() {
            return Err("work_item_id and source_session_id are required".into());
        }

        let created_at = utc_now();
        let identity = format!("{work_item_id}\0{source_session_id}\0session_rotate\0{created_at}");

        Ok(Self {
            event_id: sha256(identity.as_bytes()),
            work_item_id: work_item_id.to_owned(),
            state: FuseState::Triggered,
            reason: FuseReason::SessionRotate,
            source_session_id: Some(source_session_id.to_owned()),
            actor_role: "coordinator".into(),
            created_at,
            previous_event_id,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if !valid_sha256(&self.event_id) {
            return Err("event_id must be SHA-256".into());
        }
        if self.reason == FuseReason::SessionRotate
            && self.source_session_id.as_deref().is_none_or(str::is_empty)
        {
            return Err("session_rotate requires source_session_id".into());
        }
        if self.state == FuseState::Released && self.actor_role != "owner" {
            return Err("only owner may append a release event".into());
        }
        Ok(())
    }
}
