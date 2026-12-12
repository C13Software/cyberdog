//! Authenticated agent operations on the live renderer. Never broadcast payloads.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{atomic::AtomicBool, mpsc::SyncSender, Arc};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentRequest {
    Observe {
        #[serde(default)]
        screenshot: bool,
    },
    Set {
        snapshot_id: u64,
        element_id: String,
        value: Option<String>,
        values: Option<Vec<String>>,
        checked: Option<bool>,
    },
    Click {
        snapshot_id: u64,
        element_id: Option<String>,
        x: Option<f64>,
        y: Option<f64>,
        #[serde(default)]
        allow_submit: bool,
    },
    Move {
        snapshot_id: u64,
        x: f64,
        y: f64,
    },
    Scroll {
        snapshot_id: u64,
        x: Option<f64>,
        y: Option<f64>,
        #[serde(default)]
        delta_x: f64,
        #[serde(default)]
        delta_y: f64,
    },
    Focus {
        snapshot_id: u64,
        element_id: String,
    },
    Key {
        snapshot_id: u64,
        key: String,
        #[serde(default)]
        allow_submit: bool,
    },
    Files {
        snapshot_id: u64,
        element_id: String,
        paths: Vec<std::path::PathBuf>,
    },
    Find {
        query: String,
        #[serde(default = "forward")]
        direction: i32,
    },
}
fn forward() -> i32 {
    1
}
impl AgentRequest {
    pub fn snapshot_id(&self) -> Option<u64> {
        match self {
            Self::Observe { .. } | Self::Find { .. } => None,
            Self::Set { snapshot_id, .. }
            | Self::Click { snapshot_id, .. }
            | Self::Move { snapshot_id, .. }
            | Self::Scroll { snapshot_id, .. }
            | Self::Focus { snapshot_id, .. }
            | Self::Key { snapshot_id, .. }
            | Self::Files { snapshot_id, .. } => Some(*snapshot_id),
        }
    }
    pub fn validate(&self) -> Result<(), crate::Error> {
        let encoded = serde_json::to_vec(self).map_err(|e| crate::Error::msg(e.to_string()))?;
        if encoded.len() > 128 * 1024 {
            return Err(crate::Error::msg("Agent request exceeds 128 KiB"));
        }
        let invalid = match self {
            Self::Set {
                element_id,
                value,
                values,
                checked,
                ..
            } => {
                element_id.is_empty()
                    || (usize::from(value.is_some())
                        + usize::from(values.is_some())
                        + usize::from(checked.is_some())
                        != 1)
            }
            Self::Focus { element_id, .. } | Self::Files { element_id, .. } => {
                element_id.is_empty()
            }
            Self::Click {
                element_id, x, y, ..
            } => match (element_id, x, y) {
                (Some(id), None, None) => id.is_empty(),
                (None, Some(x), Some(y)) => !x.is_finite() || !y.is_finite(),
                _ => true,
            },
            Self::Move { x, y, .. } => !x.is_finite() || !y.is_finite(),
            Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
                ..
            } => {
                x.is_some() != y.is_some()
                    || x.is_some_and(|n| !n.is_finite())
                    || y.is_some_and(|n| !n.is_finite())
                    || !delta_x.is_finite()
                    || !delta_y.is_finite()
                    || delta_x.abs() > 10000.
                    || delta_y.abs() > 10000.
            }
            Self::Find { query, direction } => {
                query.len() > 2048 || ![-1, 0, 1].contains(direction)
            }
            Self::Key { key, .. } => ![
                "Tab",
                "Shift+Tab",
                "Enter",
                "Escape",
                "ArrowUp",
                "ArrowDown",
                "ArrowLeft",
                "ArrowRight",
                "Home",
                "End",
                "PageUp",
                "PageDown",
                "Backspace",
                "Delete",
                "Space",
            ]
            .contains(&key.as_str()),
            _ => false,
        };
        if invalid {
            return Err(crate::Error::msg("Invalid action: use one target, one set value, finite coordinates, and supported keys"));
        }
        if let Self::Files { paths, .. } = self {
            if paths.len() > 32 || paths.iter().any(|p| !p.is_absolute() || !p.is_file()) {
                return Err(crate::Error::msg(
                    "Files must be at most 32 absolute paths to existing regular files",
                ));
            }
        }
        Ok(())
    }
}
pub struct AgentReply {
    pub data: Value,
    pub png: Option<Vec<u8>>,
}
pub struct AgentTask {
    pub tab_id: u64,
    pub request: AgentRequest,
    pub cancelled: Arc<AtomicBool>,
    pub reply: SyncSender<Result<AgentReply, String>>,
}
pub type AgentHandler = Arc<dyn Fn(AgentTask) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ambiguous_and_unbounded_actions_are_rejected() {
        for value in [
            json!({"action":"click","snapshot_id":1,"x":10}),
            json!({"action":"click","snapshot_id":1,"x":10,"y":20,"element_id":"e1"}),
            json!({"action":"set","snapshot_id":1,"element_id":"e1","value":"x","checked":true}),
            json!({"action":"scroll","snapshot_id":1,"delta_y":10001}),
            json!({"action":"key","snapshot_id":1,"key":"unknown"}),
            json!({"action":"files","snapshot_id":1,"element_id":"e1","paths":["relative.txt"]}),
        ] {
            assert!(serde_json::from_value::<AgentRequest>(value)
                .unwrap()
                .validate()
                .is_err());
        }
    }
    #[test]
    fn explicit_controls_are_accepted_and_submit_opt_in_defaults_off() {
        for value in [
            json!({"action":"set","snapshot_id":1,"element_id":"e1","value":"1990-06-15"}),
            json!({"action":"set","snapshot_id":1,"element_id":"e1","values":["a","b"]}),
            json!({"action":"set","snapshot_id":1,"element_id":"e1","checked":false}),
            json!({"action":"click","snapshot_id":1,"x":10,"y":20}),
        ] {
            let request: AgentRequest = serde_json::from_value(value).unwrap();
            assert!(request.validate().is_ok());
            if let AgentRequest::Click { allow_submit, .. } = request {
                assert!(!allow_submit);
            }
        }
    }
}
