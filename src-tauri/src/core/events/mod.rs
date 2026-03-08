use crate::core::types::{now_iso, RuntimeEventPayload};
use serde_json::Value;

pub fn make_event(event_type: &str, level: &str, payload: Value) -> RuntimeEventPayload {
    RuntimeEventPayload {
        id: uuid::Uuid::new_v4().to_string(),
        event_type: event_type.to_string(),
        level: level.to_string(),
        payload,
        created_at: now_iso(),
    }
}
