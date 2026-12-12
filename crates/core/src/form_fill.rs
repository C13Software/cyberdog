//! Requests for native typing, delivered privately to the desktop event thread.

use std::sync::atomic::AtomicBool;
use std::sync::{mpsc::SyncSender, Arc};

use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize)]
pub struct FormFill {
    pub generation: u64,
    pub selector: String,
    pub text: String,
}

impl FormFill {
    pub fn validate(&self) -> Result<(), crate::Error> {
        if self.selector.trim().is_empty() || self.selector.len() > 2048 {
            return Err(crate::Error::msg(
                "Provide a CSS selector of at most 2048 bytes",
            ));
        }
        if self.text.chars().count() > 1024 || self.text.chars().any(char::is_control) {
            return Err(crate::Error::msg(
                "Typing accepts up to 1024 characters without control characters, tabs or newlines",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FormFillResult {
    pub tab_id: u64,
    pub generation: u64,
    pub characters: usize,
    pub submission_requested: bool,
}

pub struct FormFillTask {
    pub tab_id: u64,
    pub fill: FormFill,
    pub cancelled: Arc<AtomicBool>,
    pub reply: SyncSender<Result<FormFillResult, String>>,
}

pub type FormFillHandler = Arc<dyn Fn(FormFillTask) + Send + Sync>;
